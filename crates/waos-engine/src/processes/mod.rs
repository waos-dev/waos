//! `wasdk:platform/processes`: the children a process starts, each from a command file, run as
//! processes of the app it acts for (`running`, where every process is one [`Process`]). A child
//! counts as the app in what it costs and in what it uses, freezes with its parent, and ends with
//! it, whether or not its parent holds it.
//!
//! **A command reaches nothing unless added** ([`Command`]), as Fuchsia's launcher starts a
//! process: its arguments, its variables and its working directory; the folders its parent
//! holds, each mounted at the path given, as writable as the parent's handle, in files that hold
//! nothing else (no `/data`, `/cache` or `/tmp` of its own); the machines its parent holds; and
//! its parent's grants only once `inherit-grants` was called. Without them every use it makes is
//! decided by nothing granted, and told as the app's all the same, so an inspector sees it as the
//! app's.
//!
//! **What a command's file runs** is its component's code ([`CommandCode`]): one owner turns the
//! file into the code the engine runs, compiled into a code folder named by the file's content.
//!
//! **Its standard streams** are streams ([`pipes`]): its input the one its parent set, empty with
//! none, and its output and errors each read by its parent, the child waiting as it writes until
//! they are; once its parent dropped its [`Child`], what it writes goes nowhere. A terminal is
//! refused for now, `failed`: until WaOS keeps terminals a [`Terminal`] is inert, taking what is
//! written and giving no output, and `terminal-control` answers as for a process on no terminal,
//! which every process is.
//!
//! **Signals** ([`Process::signal`]): `interrupt`, `terminate`, `hangup` and `kill` end the
//! process where it stands; `stop` freezes it and its children, and `continue` thaws them. The
//! interface is served by `host`.
//!
//! The invariant: a child never reaches more than its parent. What it is given is what its parent
//! holds, as writable as the parent holds it, and every use it makes is decided through its
//! parent's access, by its parent's grants only where they were inherited.

mod command_code;
pub(crate) mod host;
pub(crate) mod pipes;

pub(crate) use command_code::CommandCode;

use futures::channel::mpsc;

use crate::files::{HandedFiles, Opened};
use crate::machines::Machine;
use crate::running::Process;
use crate::wasi::StandardInput;

/// `processes.command`: what a child is started with, as its parent adds it.
pub struct Command {
    /// The file it is in, as its parent opened it; or why that is no command file.
    file: Result<Opened, String>,
    arguments: Vec<String>,
    variables: Vec<(String, String)>,
    working_directory: Option<String>,
    inherits_grants: bool,
    /// The folders added, mounted where the command sees them; or why one could not be.
    folders: Result<HandedFiles, String>,
    machines: Vec<Machine>,
    /// What it reads: empty, unless its parent set a stream.
    input: StandardInput,
    /// Whether its parent put it on a terminal.
    on_terminal: bool,
}

/// `processes.process`: a child as its parent holds it, as Rust's `std::process::Child` is: the
/// process, and the reading ends of its output and errors until its parent takes them. Dropped,
/// the process runs on, and what it writes goes nowhere.
pub struct Child {
    process: Process,
    stdout: Option<mpsc::Receiver<Vec<u8>>>,
    stderr: Option<mpsc::Receiver<Vec<u8>>>,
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
            input: StandardInput::none(),
            on_terminal: false,
        }
    }

    /// Sets `name` to `value`, in place of what it was set to before.
    fn set_variable(&mut self, name: String, value: String) {
        self.variables.retain(|(set, _)| *set != name);
        self.variables.push((name, value));
    }
}
