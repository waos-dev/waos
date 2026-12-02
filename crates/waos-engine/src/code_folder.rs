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
//! - Pulley's bytecode, this machine's own code and code in a signed library each keep a file of
//!   their kind ([`CodeKind`]), since iOS runs one or another by how WaOS was installed and
//!   whether the user's certificate signs code ([`CodeExecution`](crate::CodeExecution)), and a
//!   start of any finds its code compiled.
//! - Code in a signed library is written by the platform ([`SignedCode`]), which opens it again
//!   for the rest of the process: wasmtime runs it where the system loaded it, and an engine whose
//!   code runs from signed libraries makes no other code executable.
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

use anyhow::{Context, Result};
use wasmtime::Engine;
use wasmtime::component::Component;

use crate::code_execution::{CodeError, SignedCode, SignedCodeMemory};
use crate::targets;

/// What the name of a file wasmtime maps ends with.
const EXTENSION: &str = "cwasm";

/// What marks a code file's name, before its [`EXTENSION`], as holding Pulley's bytecode rather
/// than this machine's own code.
const PULLEY: &str = "pulley";

/// What the name of a signed library of code ends with.
const SIGNED: &str = "signed";

/// What a code file holds, which its name says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CodeKind {
    /// This machine's own code, in a file wasmtime maps.
    Native,
    /// Pulley's bytecode, in a file wasmtime maps.
    Pulley,
    /// This machine's own code, in a library the platform signed.
    SignedLibrary,
}

impl CodeKind {
    /// The kind of code file at `file`; none for a file of no code.
    fn of_file(file: &Path) -> Option<CodeKind> {
        let extension = file.extension()?;
        if extension == SIGNED {
            return Some(CodeKind::SignedLibrary);
        }
        if extension != EXTENSION {
            return None;
        }
        let marker = file.file_stem().map(Path::new).and_then(Path::extension);
        Some(match marker {
            Some(marker) if marker == PULLEY => CodeKind::Pulley,
            _ => CodeKind::Native,
        })
    }

    /// The name of the code file of this kind for the settings whose hash is `hash`.
    fn file_name(self, hash: u64) -> String {
        match self {
            CodeKind::Native => format!("{hash:016x}.{EXTENSION}"),
            CodeKind::Pulley => format!("{hash:016x}.{PULLEY}.{EXTENSION}"),
            CodeKind::SignedLibrary => format!("{hash:016x}.{SIGNED}"),
        }
    }
}

/// The libraries an engine's code runs from, where the system runs code only from a signed
/// library: what writes and opens them, and the code memory told where each was opened.
pub(crate) struct SignedLibraries {
    pub(crate) code: Arc<dyn SignedCode>,
    pub(crate) memory: Arc<SignedCodeMemory>,
}

/// How a compiler keeps its code: `engine` compiles it, and it is kept in files wasmtime maps or,
/// with `signed`, in signed libraries.
#[derive(Clone, Copy)]
pub(crate) struct Keeping<'a> {
    pub(crate) engine: &'a Engine,
    pub(crate) signed: Option<&'a SignedLibraries>,
}

impl Keeping<'_> {
    fn kind(self) -> CodeKind {
        if self.engine.is_pulley() {
            CodeKind::Pulley
        } else if self.signed.is_some() {
            CodeKind::SignedLibrary
        } else {
            CodeKind::Native
        }
    }
}

/// Whether `code` holds current code kept as `keeping` says: a file of its own, named by its
/// target, its settings and its wasmtime.
pub(crate) fn is_compiled(keeping: Keeping<'_>, code: &Path) -> bool {
    file_of(keeping, code).is_file()
}

/// Compiles the component at `component` into `code` as `keeping` says, in place of its code
/// there if any, and removes the code other engines of its kind compiled there.
pub(crate) fn compile(
    keeping: Keeping<'_>,
    component: &Path,
    code: &Path,
) -> Result<(), CodeError> {
    in_turn(code, || compile_now(keeping, component, code))
}

/// [`compile`], in `code`'s turn.
fn compile_now(keeping: Keeping<'_>, component: &Path, code: &Path) -> Result<(), CodeError> {
    tracing::info!(
        target: targets::CODE,
        component = %component.display(),
        code = %code.display(),
        "compiling the component into its code folder"
    );
    let bytes = fs::read(component).with_context(|| format!("reading {}", component.display()))?;
    write_compiled(keeping, &bytes, code)
        .map_err(|error| error.context(format!("compiling {}", component.display())))
}

/// Compiles `component`, a component's bytes, into `code` as `keeping` says, in place of its code
/// there if any, and removes the code other engines of its kind compiled there: for a component
/// read from no path of its own, as a command an app holds.
pub(crate) fn compile_bytes(
    keeping: Keeping<'_>,
    component: &[u8],
    code: &Path,
) -> Result<(), CodeError> {
    in_turn(code, || {
        tracing::info!(target: targets::CODE, code = %code.display(), "compiling a component into its code folder");
        write_compiled(keeping, component, code)
    })
}

/// Compiles `bytes` and writes the code into `code`, removing the others of its kind.
fn write_compiled(keeping: Keeping<'_>, bytes: &[u8], code: &Path) -> Result<(), CodeError> {
    let compiled = (keeping.engine)
        .precompile_component(bytes)
        .map_err(anyhow::Error::from)?;
    fs::create_dir_all(code).with_context(|| format!("making {}", code.display()))?;
    let file = file_of(keeping, code);
    let written = match keeping.signed {
        Some(signed) => write_whole(&file, |partial| signed.code.write(&compiled, partial)),
        None => write_whole(&file, |partial| {
            write_synced(partial, &compiled).map_err(|error| anyhow::Error::from(error).into())
        }),
    };
    written.map_err(|error| error.context(format!("writing {}", file.display())))?;
    remove_others(code, &file);
    Ok(())
}

/// The component whose code `engine` compiled into `code`, mapped; not compiled where `code`
/// holds no current code of `engine`'s.
pub(crate) fn load(keeping: Keeping<'_>, code: &Path) -> Result<Component, CodeError> {
    if !is_compiled(keeping, code) {
        let missing = format!(
            "not compiled: {} holds no code this engine compiled",
            code.display()
        );
        return Err(anyhow::Error::msg(missing).into());
    }
    let file = file_of(keeping, code);
    match (keeping.kind(), keeping.signed) {
        (CodeKind::SignedLibrary, Some(signed)) => {
            tracing::info!(target: targets::CODE, code = %code.display(), "loading its code from its signed library");
            let opened = signed.code.open(&file)?;
            signed.memory.opened(opened);
            Ok(load_in_place(keeping.engine, opened)?)
        }
        (CodeKind::Pulley, _) => {
            tracing::info!(target: targets::CODE, code = %code.display(), "loading its code, interpreted");
            Ok(map(keeping.engine, &file)?)
        }
        _ => {
            tracing::info!(target: targets::CODE, code = %code.display(), "loading its native code");
            Ok(map(keeping.engine, &file)?)
        }
    }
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

/// The file code kept as `keeping` says is kept in, in `code`.
fn file_of(keeping: Keeping<'_>, code: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    keeping
        .engine
        .precompile_compatibility_hash()
        .hash(&mut hasher);
    code.join(keeping.kind().file_name(hasher.finish()))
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
            && CodeKind::of_file(&other).is_some()
            && CodeKind::of_file(&other) == CodeKind::of_file(kept)
            && let Err(error) = fs::remove_file(&other)
        {
            tracing::info!(file = %other.display(), %error, "another engine's code stays");
        }
    }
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

/// The component whose code is `code`, in a signed library the system loaded, used where it is.
#[allow(unsafe_code)]
fn load_in_place(engine: &Engine, code: &'static [u8]) -> Result<Component> {
    // SAFETY: the bytes are a library's code, opened for the rest of the process, which nothing
    // writes: the system maps it read-only and executable.
    let component = unsafe { Component::deserialize_raw(engine, std::ptr::NonNull::from(code)) };
    component
        .map_err(anyhow::Error::from)
        .context("loading the code in its signed library")
}

/// Has `write` write a file beside `path` of this writer's own, then renames it to `path`: the
/// folder holds the file only once it is whole. Where another writer put it there meanwhile, the
/// same code, that one stays.
fn write_whole(
    path: &Path,
    write: impl FnOnce(&Path) -> Result<(), CodeError>,
) -> Result<(), CodeError> {
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let written = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(".{}-{written}.partial", std::process::id()));
    let partial = PathBuf::from(partial);
    let renamed = write(&partial).and_then(|()| {
        fs::rename(&partial, path)
            .context("writing the file whole")
            .map_err(CodeError::from)
    });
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
        for name in ["old.cwasm", "old.pulley.cwasm", "old.signed", "new.cwasm"] {
            fs::write(file(name), b"code").unwrap();
        }

        remove_others(code.path(), &file("new.cwasm"));

        assert!(!file("old.cwasm").exists(), "the old native code went");
        assert!(file("old.pulley.cwasm").exists(), "Pulley's code stayed");
        assert!(file("old.signed").exists(), "the signed library stayed");
        assert!(file("new.cwasm").exists());
    }
}
