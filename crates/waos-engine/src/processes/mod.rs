//! `wasdk:platform/processes`: the commands an app starts, each a component file, run as a
//! process of its own that is part of the app. A process is an instance of a component on a
//! thread of its own (`running::process`), as a worker is of the app's own code: it counts as the
//! app in what it costs and in what it uses, is frozen with the app, and ends with it, whether or
//! not its starter holds its [`Process`]; its own workers end with it.
//!
//! **A command reaches nothing unless added** ([`Command`]), as Fuchsia's launcher starts a
//! process: its arguments, its variables and its working directory; the folders its starter
//! holds, each mounted at the path given, as writable as the starter's handle, in files that hold
//! nothing else (no `/data`, `/cache` or `/tmp` of its own); the machines its starter holds; and
//! the app's grants only once `inherit-grants` was called. Without them every use it makes is
//! decided by nothing granted, and told as the app's all the same, so an inspector sees it as the
//! app's.
//!
//! **What a command's file runs** is its component's code ([`CommandCode`]): one owner turns the
//! file into the code the engine runs, compiled into a code folder named by the file's content.
//! Today the file is a component the app holds; an installed tool's command, served in `/bin`, is
//! the next step, and resolves to the code its tool was installed with, through the same owner.
//!
//! **Its standard streams** are pipes of its own ([`pipes`]), the app's own (the app's input,
//! which is nothing for an app WaOS started, and its output), or nowhere: no input, and what it
//! writes to the app's log under the command's name. A terminal is refused for now, `failed`:
//! terminals come with WaOS's terminal, the step after `/bin`; until then a [`Terminal`] is
//! inert, taking what is written and giving no output, and `terminal-control` answers as for a
//! process on no terminal, which every process is.
//!
//! **Signals**: `interrupt`, `terminate`, `hangup` and `kill` end the process where it stands,
//! stopped or not, since WebAssembly has no handlers to run; `stop` freezes it as the app's freeze
//! does, only it, and `continue` thaws it. The interface is served by `host`.
//!
//! The invariant: a command never reaches more than its app. What it is given is what its
//! starter holds, as writable as the starter holds it, and every use it makes is decided through
//! the app's access, by the app's grants only where they were inherited.

mod command_code;
pub(crate) mod host;
pub(crate) mod pipes;

use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::{BoxFuture, Shared};
use tokio::sync::watch;
use waos_capabilities::{ExitStatus, ProgramOutput};
use wasmtime::component::Component;

pub(crate) use command_code::CommandCode;

use crate::bindings::wasdk::platform::processes::ProcessSignal;
use crate::files::{HandedFiles, Opened};
use crate::machines::Machine;
use crate::source_lines::ComponentFile;
use crate::sync::locked;
use crate::wasi::StandardInput;

/// `processes.command`: what a command is started with, as its starter adds it.
pub struct Command {
    /// The file it is in, as its starter opened it; or why that is no command file.
    file: Result<Opened, String>,
    arguments: Vec<String>,
    variables: Vec<(String, String)>,
    working_directory: Option<String>,
    inherits_grants: bool,
    /// The folders added, mounted where the command sees them; or why one could not be.
    folders: Result<HandedFiles, String>,
    machines: Vec<Machine>,
}

/// What a process is started with: its code and what its starter added.
pub(crate) struct ProcessStart {
    pub(crate) component: Component,
    /// Its file's name without the extension: its first argument, and what names it in the log.
    pub(crate) name: String,
    /// Its file, which a failure is located in.
    pub(crate) file: ComponentFile,
    pub(crate) arguments: Vec<String>,
    pub(crate) variables: Vec<(String, String)>,
    pub(crate) working_directory: Option<String>,
    pub(crate) inherits_grants: bool,
    pub(crate) folders: HandedFiles,
    pub(crate) machines: Vec<Machine>,
    pub(crate) input: StandardInput,
    /// Where what it writes goes; with none, the app's log.
    pub(crate) output: Option<Arc<dyn ProgramOutput>>,
}

/// `processes.process`: a started command, as its starter holds it. Dropping it leaves the
/// process running.
pub struct Process {
    ended: Ended,
    control: Arc<ProcessControl>,
}

/// When a process ended, and how, as every `wait` resolves with it.
pub(crate) type Ended = Shared<BoxFuture<'static, ExitStatus>>;

/// What a process's signals act on: its stop, and its end.
pub(crate) struct ProcessControl {
    stopped: watch::Sender<bool>,
    /// Ends the process with the signal that ended it; taken by the first.
    end: Mutex<Option<oneshot::Sender<ProcessSignal>>>,
    /// The engine it runs on, whose epoch a stop moves so that busy code steps out at once.
    engine: wasmtime::EngineWeak,
}

/// `processes.terminal`: a terminal, inert until WaOS keeps terminals: what is written to it goes
/// nowhere, it gives no output, and no process is started on it.
pub struct Terminal;

impl Command {
    /// A command to start from `file`: what it is in, or why that is no command's file.
    fn new(file: Result<Opened, String>) -> Command {
        Command {
            file,
            arguments: Vec::new(),
            variables: Vec::new(),
            working_directory: None,
            inherits_grants: false,
            folders: Ok(HandedFiles::default()),
            machines: Vec::new(),
        }
    }

    /// Sets `name` to `value`, in place of what it was set to before.
    fn set_variable(&mut self, name: String, value: String) {
        self.variables.retain(|(set, _)| *set != name);
        self.variables.push((name, value));
    }
}

impl ProcessControl {
    /// A process's control: what stops it, `stopped`, what ends it, `end`, and the engine it
    /// runs on.
    pub(crate) fn new(
        stopped: watch::Sender<bool>,
        end: oneshot::Sender<ProcessSignal>,
        engine: wasmtime::EngineWeak,
    ) -> ProcessControl {
        ProcessControl {
            stopped,
            end: Mutex::new(Some(end)),
            engine,
        }
    }

    /// Acts on `signal`: a stop freezes the process, code busy now stepping out at once; a
    /// continue thaws it; any other ends it, once.
    fn signal(&self, signal: ProcessSignal) {
        match signal {
            ProcessSignal::Stop => {
                self.stopped.send_replace(true);
                if let Some(engine) = self.engine.upgrade() {
                    engine.increment_epoch();
                }
            }
            ProcessSignal::Continue => {
                self.stopped.send_replace(false);
            }
            ending => {
                if let Some(end) = locked(&self.end).take() {
                    // A process that has ended has nothing to end.
                    let _ = end.send(ending);
                }
            }
        }
    }
}

impl Process {
    pub(crate) fn new(ended: Ended, control: Arc<ProcessControl>) -> Process {
        Process { ended, control }
    }
}

/// How a process ended by `signal`, as a machine says it: the signal's name without `SIG`.
pub(crate) fn ended_by(signal: ProcessSignal) -> ExitStatus {
    let name = match signal {
        ProcessSignal::Hangup => "HUP",
        ProcessSignal::Interrupt => "INT",
        ProcessSignal::Terminate => "TERM",
        ProcessSignal::Kill => "KILL",
        ProcessSignal::Stop => "STOP",
        ProcessSignal::Continue => "CONT",
    };
    ExitStatus::Signaled(name.to_owned())
}

/// The end every `wait` of a process resolves with, from `ended`, which says it once.
pub(crate) fn ended_of(ended: oneshot::Receiver<ExitStatus>) -> Ended {
    // A thread gone without saying how ended it: it panicked, as a trap would abort it.
    ended
        .map(|status| status.unwrap_or_else(|_| ExitStatus::Signaled("ABRT".to_owned())))
        .boxed()
        .shared()
}
