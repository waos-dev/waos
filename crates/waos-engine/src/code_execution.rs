//! How apps' code runs: compiled to this machine's code, or interpreted by wasmtime's Pulley where
//! the system gives an app no executable memory. Native code runs from memory the system makes
//! executable, or, where it runs code only from a signed library, from a library the platform
//! wraps and signs ([`SignedCode`]). Whoever makes the engine decides, for the system it runs on,
//! and hands the engine the value; the engine never asks the system. The one wasmtime engine
//! fixes its target when it is made, so the way code runs is decided once, there.
//!
//! The invariants: every wasmtime setting that depends on how code runs is derived here, from the
//! value ([`WasmtimeSettings::of`]), never from the system the engine is built for; and where
//! code runs from signed libraries, no other code is made executable ([`SignedCodeMemory`]).

use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use wasmtime::{Config, CustomCodeMemory};

/// How apps' code runs, which the platform decides when it makes the engine.
#[derive(Clone)]
pub enum CodeExecution {
    /// Compiled to this machine's code, in an address space as `address_space` says, made
    /// executable by the system, or run from the libraries `signed` writes and opens where the
    /// system runs code only from a signed library, as iOS.
    Native {
        address_space: AddressSpace,
        signed: Option<Arc<dyn SignedCode>>,
    },
    /// Interpreted by wasmtime's Pulley, where the system gives an app no executable memory and
    /// no way to sign code, as iOS when it was installed from a store. Many times slower than
    /// native code; only an engine built with Pulley, as iOS's is, runs it.
    Interpreted,
}

impl Default for CodeExecution {
    /// Native code the system makes executable, in a large address space: a desktop's and
    /// Android's way.
    fn default() -> CodeExecution {
        CodeExecution::Native {
            address_space: AddressSpace::Large,
            signed: None,
        }
    }
}

impl fmt::Debug for CodeExecution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodeExecution::Native {
                address_space,
                signed,
            } => f
                .debug_struct("Native")
                .field("address_space", address_space)
                .field("signed", &signed.is_some())
                .finish(),
            CodeExecution::Interpreted => f.write_str("Interpreted"),
        }
    }
}

/// How much address space the system gives an app, which decides how much each app's memory
/// reserves: a platform's fact, which matters to native code alone, since Pulley checks every
/// access itself whatever is reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressSpace {
    /// A desktop's or Android's: each memory reserves wasmtime's 4 GiB and guard pages, so most
    /// bounds checks are left to faults.
    Large,
    /// iOS's few gigabytes for an app in all, where the second app's 4 GiB failed to map: each
    /// memory reserves what it holds and room to grow.
    Small,
}

/// Code the system runs only from a signed library, as iOS runs an app's: the platform wraps the
/// code wasmtime compiles in a library and signs it, and opens it again, the way the system
/// loads a library, to run the code where it was mapped.
pub trait SignedCode: Send + Sync {
    /// Wraps `code`, what wasmtime compiled, in a library at `file` and signs it;
    /// [`CodeError::NoCertificate`] where there is no certificate to sign it with.
    fn write(&self, code: &[u8], file: &Path) -> Result<(), CodeError>;

    /// Opens the library at `file` for the rest of the process, once the system accepts its
    /// signature, and answers the code in it, mapped executable where the system loaded it;
    /// [`CodeError::NoCertificate`] where the system refuses it and there is no certificate to
    /// sign it again with.
    fn open(&self, file: &Path) -> Result<&'static [u8], CodeError>;
}

/// Why an app's code was not compiled or loaded.
#[derive(Debug)]
pub enum CodeError {
    /// It runs only from a signed library, and there is no certificate to sign one with.
    NoCertificate,
    /// For anything else, with why.
    Failed(anyhow::Error),
}

impl CodeError {
    /// This error, with `what` said of a failure; a missing certificate says enough.
    pub fn context(self, what: impl fmt::Display + Send + Sync + 'static) -> CodeError {
        match self {
            CodeError::NoCertificate => CodeError::NoCertificate,
            CodeError::Failed(error) => CodeError::Failed(error.context(what)),
        }
    }
}

impl fmt::Display for CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodeError::NoCertificate => {
                f.write_str("there is no certificate to sign the code with")
            }
            CodeError::Failed(error) => write!(f, "{error:#}"),
        }
    }
}

/// The causes are in the message already, so a chain of errors does not say them twice.
impl std::error::Error for CodeError {}

/// A failure of anything but the certificate.
impl From<anyhow::Error> for CodeError {
    fn from(error: anyhow::Error) -> CodeError {
        CodeError::Failed(error)
    }
}

impl CodeExecution {
    /// Sets `config` up to run code this way; code from signed libraries runs only once
    /// `signed_memory` was told where it was opened.
    pub(crate) fn configure(
        &self,
        config: &mut Config,
        signed_memory: Option<Arc<SignedCodeMemory>>,
    ) {
        WasmtimeSettings::of(self).apply(config);
        if let Some(memory) = signed_memory {
            config.with_custom_code_memory(Some(memory as Arc<dyn CustomCodeMemory>));
        }
    }

    /// The libraries native code runs from, where the system runs code only from them.
    pub(crate) fn signed(&self) -> Option<&Arc<dyn SignedCode>> {
        match self {
            CodeExecution::Native { signed, .. } => signed.as_ref(),
            CodeExecution::Interpreted => None,
        }
    }
}

/// The size of a page of code in a library: arm64's 16 KiB, to which its code is aligned.
const LIBRARY_PAGE: usize = 16 << 10;

/// The code memory of an engine whose code runs from signed libraries: code in a library opened
/// is executable already, as the system loaded it, and is left alone; any other is refused,
/// since the system would end the process that ran it.
#[derive(Default)]
pub(crate) struct SignedCodeMemory {
    opened: Mutex<Vec<Range<usize>>>,
}

impl SignedCodeMemory {
    /// The code at `code` was opened from a signed library and may run.
    pub(crate) fn opened(&self, code: &'static [u8]) {
        let range = code.as_ptr_range();
        (self.opened.lock().unwrap_or_else(PoisonError::into_inner))
            .push(range.start as usize..range.end as usize);
    }

    fn in_a_library(&self, code: *const u8, len: usize) -> bool {
        let start = code as usize;
        (self
            .opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter())
        .any(|library| library.start <= start && start + len <= library.end)
    }
}

impl CustomCodeMemory for SignedCodeMemory {
    fn required_alignment(&self) -> usize {
        LIBRARY_PAGE
    }

    fn publish_executable(&self, code: *const u8, len: usize) -> wasmtime::Result<()> {
        if self.in_a_library(code, len) {
            return Ok(());
        }
        wasmtime::bail!("only code in a signed library runs here, and this code is not")
    }

    fn unpublish_executable(&self, _code: *const u8, _len: usize) -> wasmtime::Result<()> {
        Ok(())
    }
}

/// Room for a memory in a small reservation to grow before it is moved and copied: a move per
/// 256 MiB grown keeps copies rare, and a dozen apps still fit in iOS's address space.
const GROWTH_IN_A_SMALL_RESERVATION: u64 = 256 << 20;

/// The wasmtime settings a way of running code takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WasmtimeSettings {
    /// The target code is compiled to; none for this machine's own.
    target: Option<&'static str>,
    /// Whether traps are faults wasmtime catches, rather than a call into the runtime at each
    /// check: Zed's native code is 416 MB with them against 830 MB without.
    signals_based_traps: bool,
    /// Whether each memory reserves only what it holds and room to grow, rather than wasmtime's
    /// 4 GiB and guard pages.
    small_reservation: bool,
}

impl WasmtimeSettings {
    /// The settings `execution` takes. Native code catches its traps by signals, whether the
    /// system made it executable or it runs from a signed library.
    fn of(execution: &CodeExecution) -> WasmtimeSettings {
        match execution {
            CodeExecution::Native { address_space, .. } => WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                small_reservation: *address_space == AddressSpace::Small,
            },
            // Pulley checks every access and traps itself, so it catches no fault, and the large
            // reservation buys it nothing.
            CodeExecution::Interpreted => WasmtimeSettings {
                target: Some("pulley64"),
                signals_based_traps: false,
                small_reservation: true,
            },
        }
    }

    /// Sets `config` up with these settings.
    fn apply(self, config: &mut Config) {
        if let Some(target) = self.target {
            config
                .target(target)
                .expect("the target is one wasmtime names");
        }
        config.signals_based_traps(self.signals_based_traps);
        if self.small_reservation {
            config.memory_reservation(0);
            config.memory_reservation_for_growth(GROWTH_IN_A_SMALL_RESERVATION);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed code that is never asked anything: what a test hands to see the settings it takes.
    struct UnusedSignedCode;

    impl SignedCode for UnusedSignedCode {
        fn write(&self, _: &[u8], _: &Path) -> Result<(), CodeError> {
            unreachable!("only the settings are read")
        }
        fn open(&self, _: &Path) -> Result<&'static [u8], CodeError> {
            unreachable!("only the settings are read")
        }
    }

    #[test]
    fn interpreted_code_runs_on_pulley_without_faults_in_a_small_reservation() {
        assert_eq!(
            WasmtimeSettings::of(&CodeExecution::Interpreted),
            WasmtimeSettings {
                target: Some("pulley64"),
                signals_based_traps: false,
                small_reservation: true,
            }
        );
    }

    #[test]
    fn native_code_traps_by_faults_in_wasmtime_s_large_reservation() {
        assert_eq!(
            WasmtimeSettings::of(&CodeExecution::default()),
            WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                small_reservation: false,
            }
        );
    }

    #[test]
    fn signed_native_code_in_a_small_address_space_traps_by_faults_in_a_small_reservation() {
        let execution = CodeExecution::Native {
            address_space: AddressSpace::Small,
            signed: Some(Arc::new(UnusedSignedCode)),
        };
        assert_eq!(
            WasmtimeSettings::of(&execution),
            WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                small_reservation: true,
            }
        );
    }

    static LIBRARY: [u8; 64] = [0; 64];

    #[test]
    fn code_in_a_signed_library_opened_is_left_as_the_system_loaded_it() {
        let memory = SignedCodeMemory::default();
        memory.opened(&LIBRARY);

        memory
            .publish_executable(LIBRARY[16..].as_ptr(), 32)
            .unwrap();
        memory
            .unpublish_executable(LIBRARY[16..].as_ptr(), 32)
            .unwrap();
    }

    #[test]
    fn code_in_no_signed_library_is_refused() {
        let memory = SignedCodeMemory::default();
        memory.opened(&LIBRARY);
        let elsewhere = [0u8; 16];

        assert!(memory.publish_executable(elsewhere.as_ptr(), 16).is_err());
    }
}
