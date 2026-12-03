//! The code serving `wasdk:platform/processes` and `wasdk:platform/terminal-control` to an
//! instance of a process: a command filled in as its parent adds to it, started as a child, its
//! pipes `machines.pipes` as a machine's command's are, waited for and signalled. A child's handle
//! is the [`Process`] itself in the store's table: deleting it leaves the child running.
//!
//! `terminal-control` answers as for a process on no terminal, which every process is until WaOS
//! keeps terminals: no size, no changes of it, and line editing and echo left as they are.

use std::path::Path;
use std::sync::Arc;

use wasmtime::component::{
    Access, Accessor, HasData, Linker, Resource, ResourceTable, StreamReader,
};

use super::pipes::pipes;
use super::{Command, CommandCode, Terminal};
use crate::bindings::wasdk::platform::machines::{ExitStatus, TerminalSize};
use crate::bindings::wasdk::platform::processes::{
    self, HostCommand, HostProcess, HostProcessWithStore, HostTerminal, HostTerminalWithStore,
    HostWithStore, ProcessSignal, StartError, Stdio,
};
use crate::bindings::wasdk::platform::terminal_control;
use crate::code_execution::CodeError;
use crate::files::mount_host::FolderToMount;
use crate::files::{Descriptor, Opened, path_of};
use crate::machines::{Machine, Pipes};
use crate::running::{ChildStart, ExitStatus as End, Process, ProcessInstances, start_child};
use crate::source_lines::ComponentFile;
use crate::wasi::StandardInput;

/// What the processes interface reads and writes in an instance's store.
pub(crate) struct ProcessesCtx<'a> {
    pub(crate) table: &'a mut ResourceTable,
    /// What the instance is made from: what a process it starts is made from, with what it adds.
    pub(crate) instances: &'a Arc<ProcessInstances>,
}

pub(crate) trait ProcessesCtxView: Send {
    fn processes_ctx(&mut self) -> ProcessesCtx<'_>;
}

struct HasProcesses;

impl HasData for HasProcesses {
    type Data<'a> = ProcessesCtx<'a>;
}

pub(crate) fn add_to_linker<T: ProcessesCtxView + 'static>(
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    processes::add_to_linker::<_, HasProcesses>(linker, T::processes_ctx)?;
    terminal_control::add_to_linker::<_, HasProcesses>(linker, T::processes_ctx)
}

impl processes::Host for ProcessesCtx<'_> {}

impl<T: ProcessesCtxView + 'static> HostWithStore<T> for HasProcesses {
    /// Resolves once the process's code is instantiated and about to run, its file compiled first
    /// where its code is not, off the instance's thread.
    async fn start(
        accessor: &Accessor<T, Self>,
        command: Resource<Command>,
        stdio: Stdio,
    ) -> wasmtime::Result<Result<(Resource<Process>, Option<Resource<Pipes>>), StartError>> {
        let prepared = accessor.with(|mut access| -> wasmtime::Result<_> {
            let context = access.get();
            let command = context.table.get(&command)?;
            Ok(prepare(command, stdio, context.instances).map(|prepared| {
                let instances = Arc::clone(context.instances);
                (prepared, instances)
            }))
        })?;
        let (prepared, instances) = match prepared {
            Ok(prepared) => prepared,
            Err(refused) => return Ok(Err(refused)),
        };
        let Prepared {
            file,
            start,
            starter_pipes,
        } = prepared;
        let command_code = instances.command_code.clone();
        let code = tokio::task::spawn_blocking(move || code_of(&command_code, &file)).await;
        let code = match code {
            Ok(Ok(code)) => code,
            Ok(Err(refused)) => return Ok(Err(refused)),
            Err(error) => return Ok(Err(StartError::Failed(format!("{error}")))),
        };
        let process = match start_child(&instances, start(code)).await {
            Ok(process) => process,
            Err(refused) => return Ok(Err(refused)),
        };
        accessor.with(|mut access| {
            let table = &mut *access.get().table;
            let process = table.push(process)?;
            let pipes = starter_pipes.map(|pipes| table.push(pipes)).transpose()?;
            Ok(Ok((process, pipes)))
        })
    }
}

/// A command's code, as its file holds it.
struct Code {
    component: wasmtime::component::Component,
    name: String,
    file: ComponentFile,
}

/// What a command is started with, but its code, which is compiled after.
struct Prepared {
    file: Opened,
    start: Box<dyn FnOnce(Code) -> ChildStart + Send>,
    /// The starter's ends of the process's pipes, where it is piped.
    starter_pipes: Option<Pipes>,
}

/// What `command` is started with, its standard streams as `stdio` says, by an instance of
/// `instances`: the starter's own input and output where it inherits them; why not, where its
/// file or a folder it was added is no longer one, or `stdio` is a terminal.
fn prepare(
    command: &Command,
    stdio: Stdio,
    instances: &ProcessInstances,
) -> Result<Prepared, StartError> {
    let file = command.file.clone().map_err(StartError::NotACommand)?;
    let folders = command.folders.clone().map_err(StartError::Failed)?;
    let (input, output, starter_pipes) = match stdio {
        Stdio::Piped => {
            let (input, output, starter) = pipes();
            (input, Some(output), Some(starter))
        }
        Stdio::Inherit => {
            let (input, output) = instances.standard_streams();
            (input, output, None)
        }
        Stdio::Null => (StandardInput::none(), None, None),
        Stdio::Terminal(_) => {
            return Err(StartError::Failed(
                "WaOS keeps no terminals yet: start it piped".to_owned(),
            ));
        }
    };
    let (arguments, variables) = (command.arguments.clone(), command.variables.clone());
    let working_directory = command.working_directory.clone();
    let inherits_grants = command.inherits_grants;
    let machines = command.machines.clone();
    let start = move |code: Code| ChildStart {
        component: code.component,
        name: code.name,
        file: code.file,
        arguments,
        variables,
        working_directory,
        inherits_grants,
        folders,
        machines,
        input,
        output,
    };
    Ok(Prepared {
        file,
        start: Box::new(start),
        starter_pipes,
    })
}

/// The code of the command in `file`, compiled by `command_code` where it is not yet: blocks for
/// seconds then. `not-a-command` for a file that is no component this engine runs.
fn code_of(command_code: &CommandCode, file: &Opened) -> Result<Code, StartError> {
    let bytes = file
        .read_whole()
        .map_err(|error| StartError::Failed(format!("reading the command's file: {error}")))?;
    if !wasmparser::Parser::is_component(&bytes) {
        return Err(StartError::NotACommand(
            "the file is no WebAssembly component".to_owned(),
        ));
    }
    let component = command_code
        .component_of(&bytes)
        .map_err(|error| match error {
            CodeError::NoCertificate => StartError::Failed(error.to_string()),
            CodeError::Failed(_) => StartError::NotACommand(error.to_string()),
        })?;
    let path = path_of(file.handle()).ok();
    let name = path.as_deref().and_then(Path::file_stem).map_or_else(
        || "command".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let file = ComponentFile::at(path.as_deref().unwrap_or(Path::new(&name)));
    Ok(Code {
        component,
        name,
        file,
    })
}

impl HostCommand for ProcessesCtx<'_> {
    /// A folder, or a folder above the mounts, is no command: its start answers `not-a-command`.
    fn new(&mut self, file: Resource<Descriptor>) -> wasmtime::Result<Resource<Command>> {
        let file = match self.table.get(&file)? {
            Descriptor::File(opened) => Ok(opened.clone()),
            _ => Err("a folder is no command".to_owned()),
        };
        Ok(self.table.push(Command::new(file))?)
    }

    fn add_argument(
        &mut self,
        command: Resource<Command>,
        argument: String,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.arguments.push(argument);
        Ok(())
    }

    fn set_variable(
        &mut self,
        command: Resource<Command>,
        name: String,
        value: String,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.set_variable(name, value);
        Ok(())
    }

    fn set_working_directory(
        &mut self,
        command: Resource<Command>,
        path: String,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.working_directory = Some(path);
        Ok(())
    }

    fn inherit_grants(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.inherits_grants = true;
        Ok(())
    }

    /// Mounted at once in the command's files, so the folder held now is the one it gets; a
    /// folder that is not one of the machine's, or a path that is no absolute path of names or is
    /// taken already, fails the start.
    fn add_folder(
        &mut self,
        command: Resource<Command>,
        path: String,
        folder: Resource<Descriptor>,
    ) -> wasmtime::Result<()> {
        let held = FolderToMount::of(self.table.get(&folder)?);
        let command = self.table.get_mut(&command)?;
        let Ok(folders) = &command.folders else {
            return Ok(());
        };
        let mounted = held.and_then(|held| {
            let at = Path::new(&path);
            folders.mount_anywhere(held.folder.path(), at, held.writable, held.kind)
        });
        if let Err(code) = mounted {
            command.folders = Err(format!("the folder at {path}: {code:?}"));
        }
        Ok(())
    }

    fn add_machine(
        &mut self,
        command: Resource<Command>,
        machine: Resource<Machine>,
    ) -> wasmtime::Result<()> {
        let machine = Arc::clone(self.table.get(&machine)?);
        self.table.get_mut(&command)?.machines.push(machine);
        Ok(())
    }

    fn drop(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.delete(command)?;
        Ok(())
    }
}

impl HostProcess for ProcessesCtx<'_> {
    fn signal(
        &mut self,
        process: Resource<Process>,
        signal: ProcessSignal,
    ) -> wasmtime::Result<()> {
        self.table.get(&process)?.signal(signal.into());
        Ok(())
    }

    /// Leaves the process running, until the program ends.
    fn drop(&mut self, process: Resource<Process>) -> wasmtime::Result<()> {
        self.table.delete(process)?;
        Ok(())
    }
}

impl<T: ProcessesCtxView + 'static> HostProcessWithStore<T> for HasProcesses {
    async fn wait(
        accessor: &Accessor<T, Self>,
        process: Resource<Process>,
    ) -> wasmtime::Result<ExitStatus> {
        let ended = accessor.with(|mut access| -> wasmtime::Result<_> {
            Ok(access.get().table.get(&process)?.wait())
        })?;
        Ok(exit_status_of(ended.await))
    }
}

/// How a child ended, as a machine's command says it: the code it exited with; the signal that
/// ended it, without `SIG`, `KILL` where its parent's end ended it, and `ABRT` for a trap.
fn exit_status_of(end: End) -> ExitStatus {
    let signaled = |name: &str| ExitStatus::Signaled(name.to_owned());
    match end {
        End::Exited(code) => ExitStatus::Exited(code),
        End::Signaled(signal) => signaled(signal_name(signal)),
        End::Stopped => signaled("KILL"),
        End::Failed(_) => signaled("ABRT"),
    }
}

/// A signal's name, as a machine says it: without `SIG`.
fn signal_name(
    signal: waos_capabilities::wit::wasdk::platform::processes::ProcessSignal,
) -> &'static str {
    use waos_capabilities::wit::wasdk::platform::processes::ProcessSignal as Signal;
    match signal {
        Signal::Hangup => "HUP",
        Signal::Interrupt => "INT",
        Signal::Terminate => "TERM",
        Signal::Kill => "KILL",
        Signal::Stop => "STOP",
        Signal::Continue => "CONT",
    }
}

impl HostTerminal for ProcessesCtx<'_> {
    fn new(&mut self, _size: TerminalSize) -> wasmtime::Result<Resource<Terminal>> {
        Ok(self.table.push(Terminal)?)
    }

    fn resize(
        &mut self,
        _terminal: Resource<Terminal>,
        _size: TerminalSize,
    ) -> wasmtime::Result<()> {
        Ok(())
    }

    fn set_foreground(
        &mut self,
        _terminal: Resource<Terminal>,
        _process: Resource<Process>,
    ) -> wasmtime::Result<()> {
        Ok(())
    }

    fn drop(&mut self, terminal: Resource<Terminal>) -> wasmtime::Result<()> {
        self.table.delete(terminal)?;
        Ok(())
    }
}

impl<T: ProcessesCtxView + 'static> HostTerminalWithStore<T> for HasProcesses {
    /// Taken, and gone: no process is on the terminal to read it.
    async fn write(
        _accessor: &Accessor<T, Self>,
        _terminal: Resource<Terminal>,
        _data: Vec<u8>,
    ) -> wasmtime::Result<()> {
        Ok(())
    }

    /// None: nothing writes to the terminal.
    fn output(
        _access: Access<T, Self>,
        _terminal: Resource<Terminal>,
    ) -> wasmtime::Result<Option<StreamReader<u8>>> {
        Ok(None)
    }
}

impl terminal_control::Host for ProcessesCtx<'_> {
    fn size(&mut self) -> wasmtime::Result<Option<TerminalSize>> {
        Ok(None)
    }

    fn set_line_editing(&mut self, _on: bool) -> wasmtime::Result<()> {
        Ok(())
    }

    fn set_echo(&mut self, _on: bool) -> wasmtime::Result<()> {
        Ok(())
    }
}

impl<T: ProcessesCtxView + 'static> terminal_control::HostWithStore<T> for HasProcesses {
    fn size_changes(
        _access: Access<T, Self>,
    ) -> wasmtime::Result<Option<StreamReader<TerminalSize>>> {
        Ok(None)
    }
}
