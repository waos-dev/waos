//! The WASI a program's `std` imports on `wasm32-wasip3`, Preview 3, served by `wasmtime-wasi`
//! with nothing of this machine in it: its standard input is the stream its parent set, nothing
//! for an app's own process ([`input`]), its standard output goes to the output chosen for it, or
//! to `tracing` ([`output`]), its monotonic clock is the program's own ([`clock`]), its
//! environment holds the variables whoever ran it gave it over the standard ones every process
//! reads, `HOME`, `USER` and `PATH`, and the engine's `TMPDIR` where it has a `/tmp` of its own,
//! its working directory is the one its parent set, `/` unless set, and its randomness is the
//! system's. Its filesystem is not `wasmtime-wasi`'s: the engine serves it from the program's
//! mounts (`files`), and its sockets from the program's network (`network`). Preview 2 is not
//! served: nothing a program is built with imports it.
//!
//! The invariant: nothing here reaches outside the engine but through a check of the program's
//! grants. What a program reaches of this machine comes through its environment, which `files`,
//! `network` and the other interfaces serve.

mod clock;
mod input;
mod output;

use std::sync::Arc;

use waos_capabilities::{OutputStream, ProgramOutput};
use wasmtime::component::Linker;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiView};

use crate::access::ProgramAccess;
use crate::clock::Clock;
use crate::files::{BIN, DATA, TMP};
use clock::MonotonicClock;
pub(crate) use input::StandardInput;
use output::StandardStream;

/// Every WASI interface a program may import that `wasmtime-wasi` serves.
pub(crate) fn add_to_linker<T: WasiView + 'static>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    wasmtime_wasi::p3::clocks::add_to_linker(linker)?;
    wasmtime_wasi::p3::random::add_to_linker(linker)?;
    wasmtime_wasi::p3::cli::add_to_linker(linker)?;
    Ok(())
}

/// How a program was started, as its WASI reads it: its name and its arguments after it, the
/// variables whoever ran it gave it, the folder it starts in, where one was set, and its standard
/// input and where its output goes, to the log under its name where nothing was chosen.
pub(crate) struct Invocation<'a> {
    pub(crate) name: &'a str,
    pub(crate) arguments: &'a [String],
    pub(crate) variables: &'a [(String, String)],
    pub(crate) working_directory: Option<&'a str>,
    pub(crate) input: StandardInput,
    pub(crate) output: Option<Arc<dyn ProgramOutput>>,
}

/// The WASI context a program starts with, as `invocation` says, each write to its standard
/// streams told through its `access`, the time on `clock`, and its variables
/// ([`set_variables`]), `TMPDIR` among them where it has a temporary folder.
pub(crate) fn context(
    invocation: Invocation<'_>,
    clock: Clock,
    access: &ProgramAccess,
    has_temporary_folder: bool,
) -> WasiCtx {
    let Invocation {
        name,
        arguments,
        variables,
        working_directory,
        input,
        output,
    } = invocation;
    let mut wasi = WasiCtxBuilder::new();
    wasi.arg(name).args(arguments);
    set_variables(&mut wasi, variables, has_temporary_folder);
    if let Some(folder) = working_directory {
        wasi.initial_cwd(folder);
    }
    wasi.stdin(input);
    wasi.stdout(StandardStream::new(
        name,
        OutputStream::Stdout,
        output.clone(),
        access.clone(),
    ));
    wasi.stderr(StandardStream::new(
        name,
        OutputStream::Stderr,
        output,
        access.clone(),
    ));
    wasi.monotonic_clock(MonotonicClock::new(clock));
    wasi.build()
}

/// Sets the variables the program reads: `variables`, as whoever started it gave them, over the
/// standard ones, as `posix_spawn`'s environment is the one its caller passes; and `TMPDIR` where
/// the program has a temporary folder, which wins where both name one: it names the program's own
/// `/tmp`, not a folder of the machine.
fn set_variables(
    wasi: &mut WasiCtxBuilder,
    variables: &[(String, String)],
    has_temporary_folder: bool,
) {
    let is_given = |name: &str| variables.iter().any(|(given, _)| given == name);
    for (name, value) in STANDARD_VARIABLES {
        if !is_given(name) {
            wasi.env(name, value);
        }
    }
    for (name, value) in variables {
        if !(has_temporary_folder && name == TEMPORARY_FOLDER) {
            wasi.env(name, value);
        }
    }
    if has_temporary_folder {
        // What a program that names its temporary folder reads: `std::env::temp_dir` reads
        // nothing on WASI, and tempfile takes it through `override_temp_dir`.
        wasi.env(TEMPORARY_FOLDER, TMP);
    }
}

/// The variables every process reads unless whoever started it set them, as a Unix login sets
/// them: its home, its app's own folder as it sees it, which a child sees only where its parent
/// added a folder there; its user, one name for every app, as iOS names every app's user `mobile`,
/// since apps are kept apart by WaOS, not by users; and where its commands are. `SHELL` is none of
/// them, set only by a parent that names one, nor `TERM`, while no process is on a terminal.
const STANDARD_VARIABLES: [(&str, &str); 3] = [("HOME", DATA), ("USER", "user"), ("PATH", BIN)];

/// The variable naming the program's temporary folder, `/tmp`.
const TEMPORARY_FOLDER: &str = "TMPDIR";
