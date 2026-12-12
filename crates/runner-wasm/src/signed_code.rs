//! Signed executable AOT code loading for platforms that prohibit unsigned RWX/RX memory
//! mappings (physical iOS devices).
//!
//! The platform provides a [`SignedCodeLoader`] that wraps Wasmtime's precompiled AArch64 bytes
//! into a Mach-O `.dylib`, signs it with the user's Apple signing certificate, validates it with
//! `F_ADDFILESIGS_RETURN` / `F_CHECK_LV`, and `dlopen`s it so dyld maps `__TEXT,__waos_code`
//! read-only and executable for the lifetime of the process.
//!
//! [`SignedCodeMemory`] implements [`wasmtime::CustomCodeMemory`] so Wasmtime leaves those
//! already-executable `__TEXT` pages untouched (no `mprotect`) when deserializing in place via
//! [`Component::deserialize_raw`].

use std::ops::Range;
use std::ptr::NonNull;
use std::sync::RwLock;

use wasmtime::component::Component;
use wasmtime::{CustomCodeMemory, Engine, bail};

/// Apple Silicon page size (16 KiB), matching the Mach-O `__TEXT,__waos_code` alignment.
pub(crate) const SIGNED_CODE_ALIGNMENT: usize = 16 << 10;

/// Platform-supplied loader for signed executable AOT code.
pub trait SignedCodeLoader: Send + Sync {
    /// Returns a non-zero generation/fingerprint token when signing credentials are ready, or `0`
    /// when unavailable (letting [`Runner`](crate::Runner) immediately use its fallback engine
    /// without running a native compile first).
    fn availability_tag(&self) -> u64;

    /// Returns a process-lifetime `r-x` slice holding the precompiled artifact for
    /// `(engine_key, content_key)`.
    ///
    /// `compile` is invoked lazily only on cache miss so warm launches skip AOT compilation.
    fn load_or_sign(
        &self,
        engine_key: &str,
        content_key: &str,
        compile: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<&'static [u8], String>;
}

/// [`CustomCodeMemory`] that accepts code ranges mapped by the OS loader (signed `.dylib`
/// `__TEXT` sections) without calling `mprotect`, and refuses all other ranges.
#[derive(Default)]
pub(crate) struct SignedCodeMemory {
    ranges: RwLock<Vec<Range<usize>>>,
}

impl SignedCodeMemory {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(&self, code: &'static [u8]) {
        let ptr_range = code.as_ptr_range();
        let range = (ptr_range.start as usize)..(ptr_range.end as usize);
        let mut ranges = self.ranges.write().unwrap_or_else(|p| p.into_inner());
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }

    fn contains(&self, code: *const u8, len: usize) -> bool {
        let start = code as usize;
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        let ranges = self.ranges.read().unwrap_or_else(|p| p.into_inner());
        ranges
            .iter()
            .any(|range| range.start <= start && end <= range.end)
    }
}

impl CustomCodeMemory for SignedCodeMemory {
    fn required_alignment(&self) -> usize {
        SIGNED_CODE_ALIGNMENT
    }

    fn publish_executable(&self, code: *const u8, len: usize) -> wasmtime::Result<()> {
        if self.contains(code, len) {
            Ok(())
        } else {
            bail!("signed code memory refused unsigned range {:p}+{len}", code)
        }
    }

    fn unpublish_executable(&self, _code: *const u8, _len: usize) -> wasmtime::Result<()> {
        // Signed `__TEXT` pages stay read-only/executable for the lifetime of the process;
        // never call `mprotect` when dropping a component.
        Ok(())
    }
}

#[allow(unsafe_code)]
pub(crate) fn deserialize_in_place(
    engine: &Engine,
    memory: &SignedCodeMemory,
    code: &'static [u8],
) -> wasmtime::Result<Component> {
    memory.register(code);
    // SAFETY: `code` is a process-lifetime `r-x` slice mapped from a signed binary whose
    // `__TEXT,__waos_code` bytes were produced by `engine.precompile_component` and registered
    // in `memory` so Wasmtime performs no `mprotect` on it.
    unsafe { Component::deserialize_raw(engine, NonNull::from(code)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    static FAKE_TEXT: [u8; 64] = [0; 64];

    #[test]
    fn signed_code_memory_accepts_registered_ranges_and_rejects_others() {
        let mem = SignedCodeMemory::new();
        assert_eq!(mem.required_alignment(), SIGNED_CODE_ALIGNMENT);
        assert!(mem.publish_executable(FAKE_TEXT.as_ptr(), 32).is_err());

        mem.register(&FAKE_TEXT);
        mem.publish_executable(FAKE_TEXT.as_ptr(), 64).unwrap();
        mem.publish_executable(FAKE_TEXT[16..].as_ptr(), 32)
            .unwrap();
        mem.unpublish_executable(FAKE_TEXT.as_ptr(), 64).unwrap();

        let other = [0u8; 32];
        assert!(mem.publish_executable(other.as_ptr(), 32).is_err());
    }

    #[test]
    fn runner_tracks_signed_loader_availability_and_falls_back_on_signing_error() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

        use crate::{CompileError, Runner};

        struct FakeLoader {
            tag: AtomicU64,
            calls: AtomicUsize,
        }

        impl SignedCodeLoader for FakeLoader {
            fn availability_tag(&self) -> u64 {
                self.tag.load(Ordering::Relaxed)
            }

            fn load_or_sign(
                &self,
                engine_key: &str,
                content_key: &str,
                compile: &mut dyn FnMut() -> Result<Vec<u8>, String>,
            ) -> Result<&'static [u8], String> {
                assert!(!engine_key.is_empty());
                assert_eq!(content_key.len(), 32);
                self.calls.fetch_add(1, Ordering::Relaxed);
                let compiled = compile()?;
                assert!(!compiled.is_empty());
                Err("simulated F_CHECK_LV failure".to_owned())
            }
        }

        let loader = Arc::new(FakeLoader {
            tag: AtomicU64::new(0),
            calls: AtomicUsize::new(0),
        });
        let runner = Runner::builder()
            .with_signed_code_loader(loader.clone())
            .build()
            .unwrap();

        // Empty valid Wasm component (no `wasi:cli/run` export -> `CompileError::NoRun`).
        let empty_component = &[0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00];

        // While tag == 0, loader is skipped completely.
        assert_eq!(runner.execution_tag(), 0);
        assert_eq!(
            runner.compile(empty_component).err(),
            Some(CompileError::NoRun)
        );
        assert_eq!(loader.calls.load(Ordering::Relaxed), 0);

        // Once credentials are available, loader is invoked (precompiling native bytes), and a
        // signing error falls back cleanly to the default engine instead of failing compilation.
        loader.tag.store(0x1234_5678, Ordering::Relaxed);
        assert_eq!(runner.execution_tag(), 0x1234_5678);
        assert_eq!(
            runner.compile(empty_component).err(),
            Some(CompileError::NoRun)
        );
        assert_eq!(loader.calls.load(Ordering::Relaxed), 1);
    }
}
