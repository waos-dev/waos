//! A component's code folder: the code the engine compiles from one component, kept in a folder
//! the caller gives beside it, and loaded by mapping its file rather than reading it. Compiling
//! and loading are apart, as wasmtime's `Engine::precompile_component` and
//! `Component::deserialize_file` are: only [`compile`] compiles, and [`load`] only maps. The code's
//! pages are then the file's, clean, which the system drops and reads again as it likes, where
//! code read from a file is decompressed into the process's own memory: 4 MiB of footprint
//! against 104 MiB, and a load of 4-9 ms against 57 ms (measured on gallery).
//!
//! The invariants a later editor will break:
//! - A code folder belongs to one component that never changes. Nothing here checks the
//!   component against its code: a component changed in place would map the code of what it was.
//! - Each file is named by the engine that compiled it, from its `precompile_compatibility_hash`,
//!   which covers its target, its settings and wasmtime's version, so an engine of another
//!   wasmtime or other settings finds no file of its own: the one check of whether code is
//!   current ([`is_compiled`]), which whoever compiles asks first. A file that is there but does
//!   not map fails to load, and nothing compiles it again. The name carries native unwind
//!   information too, which wasmtime maps whether the engine asked for it or not.
//! - Pulley's bytecode and this machine's own code each keep a file, its name marked `.pulley`
//!   for Pulley's, since iOS runs one or the other by whether a debugger is attached
//!   ([`CodeExecution`](crate::CodeExecution)), and a start of either finds its code compiled.
//! - A file is never changed where it is, since a running program may map it: it is written whole
//!   beside its name and renamed to it. Other engines' files of its kind, native or Pulley's, are
//!   removed when this one's is written; one a program maps (Windows refuses to remove it) stays,
//!   never mapped again, and goes at a later compile or with the folder.
//! - One compile of a folder at a time in a process, and a load never writes: Windows refuses to
//!   open a file while a rename replaces it ("used by another process"), so whoever compiles a
//!   folder others may be loading from compiles it once, where it holds no current code.
//! - Only this module writes the files it maps. wasmtime trusts what it maps, as it trusts its
//!   own cache directory: a file anyone else can write is a way into the process.

use std::collections::HashMap;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use anyhow::{Context, Result, ensure};
use wasmtime::Engine;
use wasmtime::component::Component;

/// What a code file's name ends with.
const EXTENSION: &str = "cwasm";

/// What marks a code file's name, before its [`EXTENSION`], as holding Pulley's bytecode rather
/// than this machine's own code.
const PULLEY: &str = "pulley";

/// Whether `code` holds current code for `engine`: a file of its own, named by its target, its
/// settings and its wasmtime.
pub(crate) fn is_compiled(engine: &Engine, code: &Path) -> bool {
    file_of(engine, code).is_file()
}

/// Compiles the component at `component` with `engine` into `code`, in place of this engine's
/// code there if any, and removes the code other engines of its kind compiled there.
pub(crate) fn compile(engine: &Engine, component: &Path, code: &Path) -> Result<()> {
    in_turn(code, || compile_now(engine, component, code))
}

/// [`compile`], in `code`'s turn.
fn compile_now(engine: &Engine, component: &Path, code: &Path) -> Result<()> {
    tracing::info!(
        component = %component.display(),
        "compiling the component into {}",
        code.display()
    );
    let bytes = fs::read(component).with_context(|| format!("reading {}", component.display()))?;
    let compiled = engine
        .precompile_component(&bytes)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("compiling {}", component.display()))?;
    fs::create_dir_all(code).with_context(|| format!("making {}", code.display()))?;
    let file = file_of(engine, code);
    write_whole(&file, &compiled).with_context(|| format!("writing {}", file.display()))?;
    remove_others(code, &file);
    Ok(())
}

/// The component whose code `engine` compiled into `code`, mapped; not compiled where `code`
/// holds no current code of `engine`'s.
pub(crate) fn load(engine: &Engine, code: &Path) -> Result<Component> {
    ensure!(
        is_compiled(engine, code),
        "not compiled: {} holds no code this engine compiled",
        code.display()
    );
    map(engine, &file_of(engine, code))
}

/// Runs `compile` in `code`'s turn: one compile of a folder at a time in this process.
fn in_turn<T>(code: &Path, compile: impl FnOnce() -> T) -> T {
    static TURNS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let turn = {
        // Every change leaves the map whole, so one that panicked leaves nothing half-changed.
        let mut turns = TURNS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(turns.entry(code.to_owned()).or_default())
    };
    // A compile that panicked wrote nothing whole, so the folder is as it was.
    let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
    compile()
}

/// The file `engine`'s code is kept in, in `code`.
fn file_of(engine: &Engine, code: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    let hash = hasher.finish();
    if engine.is_pulley() {
        code.join(format!("{hash:016x}.{PULLEY}.{EXTENSION}"))
    } else {
        code.join(format!("{hash:016x}.{EXTENSION}"))
    }
}

/// Whether the code file at `file` holds Pulley's bytecode.
fn is_pulley_file(file: &Path) -> bool {
    file.file_stem()
        .map(Path::new)
        .and_then(Path::extension)
        .is_some_and(|marker| marker == PULLEY)
}

/// Removes every code file of `code` of `kept`'s kind but `kept`; one a program maps stays, said
/// so.
fn remove_others(code: &Path, kept: &Path) {
    let Ok(entries) = fs::read_dir(code) else {
        return;
    };
    for other in entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
    {
        if other != kept
            && other
                .extension()
                .is_some_and(|extension| extension == EXTENSION)
            && is_pulley_file(&other) == is_pulley_file(kept)
            && let Err(error) = fs::remove_file(&other)
        {
            tracing::info!(file = %other.display(), %error, "another engine's code stays");
        }
    }
}

/// The component whose prebuilt code is `code`, a section of a signed binary the system loaded,
/// used where it is: wasmtime refuses it when it was compiled by another wasmtime or with other
/// settings it checks.
#[allow(unsafe_code)]
pub(crate) fn load_in_place(engine: &Engine, code: &'static [u8]) -> Result<Component> {
    // SAFETY: the bytes are a binary's section, which lives as long as the process and which
    // nothing writes: the system maps it read-only and executable.
    let component = unsafe { Component::deserialize_raw(engine, std::ptr::NonNull::from(code)) };
    component
        .map_err(anyhow::Error::from)
        .context("loading the prebuilt code in place")
}

/// Maps the code compiled into `compiled`; wasmtime refuses it when it was compiled by another
/// wasmtime or with other settings it checks.
// Mapping code compiled earlier is an unsafe API of wasmtime's, wrapped here; the rest of the
// crate has no `unsafe`.
#[allow(unsafe_code)]
fn map(engine: &Engine, compiled: &Path) -> Result<Component> {
    // SAFETY: the file is one `compile` wrote, into a folder only this module writes, and it is
    // never changed where it is, only removed, so the pages mapped stay as they were for as long
    // as the component lives.
    let component = unsafe { Component::deserialize_file(engine, compiled) };
    component
        .map_err(anyhow::Error::from)
        .with_context(|| format!("mapping {}", compiled.display()))
}

/// Writes `contents` into a file beside `path` of this writer's own, then renames it to `path`:
/// the folder holds the file only once it is whole. Where another writer put it there meanwhile,
/// the same code, that one stays.
fn write_whole(path: &Path, contents: &[u8]) -> Result<()> {
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let written = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(".{}-{written}.partial", std::process::id()));
    let partial = PathBuf::from(partial);
    let renamed = write_synced(&partial, contents)
        .and_then(|()| fs::rename(&partial, path))
        .context("writing the file whole");
    if renamed.is_err() {
        let _ = fs::remove_file(&partial);
        if path.is_file() {
            return Ok(());
        }
    }
    renamed
}

fn write_synced(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compile_removes_only_the_code_of_its_own_kind() {
        let code = tempfile::tempdir().unwrap();
        let file = |name: &str| code.path().join(name);
        for name in ["old.cwasm", "old.pulley.cwasm", "new.cwasm"] {
            fs::write(file(name), b"code").unwrap();
        }

        remove_others(code.path(), &file("new.cwasm"));

        assert!(!file("old.cwasm").exists(), "the old native code went");
        assert!(file("old.pulley.cwasm").exists(), "Pulley's code stayed");
        assert!(file("new.cwasm").exists());
    }
}
