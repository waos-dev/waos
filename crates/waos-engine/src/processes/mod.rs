//! `wasdk:platform/processes`: the children a process starts, each from a command file, run as
//! processes of the app it acts for (`running`, where every process is one [`Process`]). A child
//! counts as the app in what it costs and in what it uses, freezes with its parent, and ends with
//! it, whether or not its parent holds it.
//!
//! **A command reaches nothing unless added** ([`Command`]), as Fuchsia's launcher starts a
//! process: its arguments, its variables and its working directory; the folders its parent
//! holds, each mounted at the path given, as writable as the parent's handle; the machines its
//! parent holds; and each kind of its parent's things whole only once its `inherit-*` call was
//! made ([`Inherited`]): every folder its parent sees, its app's `/data`, `/cache` and `/tmp`
//! shared, and the folders its grants mount, read live; its parent's variables, under those
//! set; its parent's grants; and the machines its parent holds, read live. Without its parent's
//! folders it sees only `/bin`, `/dev` and what was added; without its grants every use it makes
//! is decided by nothing granted, and told as the app's all the same, so an inspector sees it as
//! the app's. A folder added at a path the child has already, inherited or added before, or at or
//! beneath the system's `/bin` or `/dev`, refuses its start, `path-taken`, as `fdio_spawn` refuses
//! a namespace entry at a path taken, before its code is loaded.
//!
//! **A command is a file in `/bin`**, where every process sees the commands installed apps declare,
//! each named by its command (`files`): it runs its app's code, which WaOS compiled at install,
//! loaded as the child starts. A file anywhere else is no command, `not-a-command`.
//!
//! **Every process has `/dev/null`**, among the device files the engine serves (`files`), whatever
//! its parent added, **and a standard environment**, `HOME`, `USER`, `PATH`, and `TMPDIR` where it
//! has a `/tmp`, which its parent's variables, where inherited, win over, and those its parent
//! sets over them, as `posix_spawn`'s environment is its caller's (`wasi`).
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

pub(crate) mod host;
pub(crate) mod pipes;

use futures::channel::mpsc;

use crate::bindings::wasdk::platform::processes::StartError;
use crate::files::HandedFiles;
use crate::machines::Machine;
use crate::running::{Inherited, Process};
use crate::wasi::StandardInput;

/// `processes.command`: what a child is started with, as its parent adds it.
pub struct Command {
    /// Its name in `/bin`, which its file was opened as; or why that file is no command.
    name: Result<String, String>,
    arguments: Vec<String>,
    variables: Vec<(String, String)>,
    working_directory: Option<String>,
    /// Which kinds of its parent's things it is given whole.
    inherited: Inherited,
    /// The folders added, mounted where the command sees them; or why one could not be.
    folders: Result<HandedFiles, StartError>,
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
    /// A command to start by its `name` in `/bin`, or why its file is no command.
    fn new(name: Result<String, String>) -> Command {
        Command {
            name,
            arguments: Vec::new(),
            variables: Vec::new(),
            working_directory: None,
            inherited: Inherited::default(),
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
