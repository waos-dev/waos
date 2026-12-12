//! On-disk AOT compiled component cache loaded via `Component::deserialize_file` (mmap).
//!
//! Compared to Wasmtime's compressed built-in cache, mapping `.cwasm` directly keeps compiled
//! machine code in clean file-backed pages that the OS can page in/out on demand, avoiding
//! 100+ MiB of anonymous RAM decompression overhead for large components like Zed.

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use wasmtime::Engine;
use wasmtime::component::Component;

const EXTENSION: &str = "cwasm";
/// Total size budget for cached `.cwasm` artifacts before oldest entries are evicted.
const MAX_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Content-addressed AOT code cache rooted at a private host directory (e.g. `~/.waos/code-cache`).
pub(crate) struct CodeCache {
    dir: PathBuf,
}

impl CodeCache {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Loads the precompiled component for `(engine, bytes)` via mmap, compiling and caching it
    /// atomically on a cache miss.
    pub(crate) fn load_or_compile(
        &self,
        engine: &Engine,
        bytes: &[u8],
    ) -> wasmtime::Result<Component> {
        let prefix = engine_prefix(engine);
        let key = content_key(bytes);
        let path = self.dir.join(format!("{prefix}{key}.{EXTENSION}"));

        if path.is_file() {
            match deserialize_file(engine, &path) {
                Ok(component) => {
                    tracing::debug!(path = %path.display(), "loaded component from AOT code cache");
                    return Ok(component);
                }
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        "cached component failed to load, recompiling: {err:#}"
                    );
                    let _ = fs::remove_file(&path);
                }
            }
        }

        let compiled = engine.precompile_component(bytes)?;
        match write_atomic(&self.dir, &path, &compiled) {
            Ok(()) => {
                prune_cache(&self.dir, &prefix, &path, MAX_CACHE_BYTES);
                deserialize_file(engine, &path)
            }
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    "failed to write AOT code cache, loading in memory: {err}"
                );
                deserialize_bytes(engine, &compiled)
            }
        }
    }
}

pub(crate) fn engine_prefix(engine: &Engine) -> String {
    let mut hasher = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    format!("{:016x}-", hasher.finish())
}

pub(crate) fn content_key(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn write_atomic(dir: &Path, target: &Path, contents: &[u8]) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(dir)?;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut partial = target.as_os_str().to_owned();
    partial.push(format!(".{}-{seq}.partial", std::process::id()));
    let partial = PathBuf::from(partial);

    let result = (|| {
        let mut file = File::create(&partial)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&partial, target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

/// Removes `.cwasm` files from older engines and evicts oldest entries if total size exceeds
/// `max_bytes` (never removing `keep`).
fn prune_cache(dir: &Path, current_prefix: &str, keep: &Path, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut kept_entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some(EXTENSION) {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(current_prefix) {
            let _ = fs::remove_file(&path);
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            let len = meta.len();
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total_bytes = total_bytes.saturating_add(len);
            if path != keep {
                kept_entries.push((path, len, modified));
            }
        }
    }

    if total_bytes <= max_bytes {
        return;
    }
    kept_entries.sort_by_key(|(_, _, modified)| *modified);
    for (path, len, _) in kept_entries {
        if total_bytes <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

#[allow(unsafe_code)]
fn deserialize_file(engine: &Engine, path: &Path) -> wasmtime::Result<Component> {
    // SAFETY: `path` lives inside WaOS's private code cache directory, is written atomically via
    // write+rename from `engine.precompile_component`, and is never mutated in place while mapped.
    unsafe { Component::deserialize_file(engine, path) }
}

#[allow(unsafe_code)]
fn deserialize_bytes(engine: &Engine, bytes: &[u8]) -> wasmtime::Result<Component> {
    // SAFETY: `bytes` was just returned by `engine.precompile_component` on this same `engine`.
    unsafe { Component::deserialize(engine, bytes) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmtime::Config;

    fn test_engine() -> Engine {
        let mut config = Config::new();
        config.wasm_component_model(true);
        Engine::new(&config).unwrap()
    }

    fn empty_component_bytes() -> &'static [u8] {
        // Minimal valid WebAssembly component binary: magic + component version (0x0d, 0x00, 0x01, 0x00).
        &[0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]
    }

    #[test]
    fn code_cache_persists_hits_heals_corruption_and_prunes_stale_engines() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = test_engine();
        let cache = CodeCache::new(tmp.path().to_path_buf());
        let bytes = empty_component_bytes();

        // Seed a stale file from a different engine hash.
        let stale = tmp.path().join("0000000000000000-deadbeef.cwasm");
        fs::write(&stale, b"stale").unwrap();

        // Cold compile creates the cached `.cwasm` and prunes the stale engine artifact.
        cache.load_or_compile(&engine, bytes).unwrap();
        assert!(!stale.exists(), "stale engine artifact should be pruned");

        let prefix = engine_prefix(&engine);
        let expected = tmp
            .path()
            .join(format!("{prefix}{}.{EXTENSION}", content_key(bytes)));
        assert!(expected.is_file(), "compiled artifact should exist on disk");
        let first_mtime = fs::metadata(&expected).unwrap().modified().unwrap();

        // Warm load reuses the existing file without rewriting it.
        cache.load_or_compile(&engine, bytes).unwrap();
        assert_eq!(
            fs::metadata(&expected).unwrap().modified().unwrap(),
            first_mtime
        );

        // Corrupting the cached file triggers automatic recovery.
        fs::write(&expected, b"corrupted-not-cwasm").unwrap();
        cache.load_or_compile(&engine, bytes).unwrap();
        assert!(fs::metadata(&expected).unwrap().len() > 20);
    }
}
