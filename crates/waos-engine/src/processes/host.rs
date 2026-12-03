//! The code serving `wasdk:platform/processes` and `wasdk:platform/terminal-control` to an
//! instance of a process: a command filled in as its parent adds to it, started as a child, its
//! output read as streams, waited for and signalled. A child's handle is its [`Child`] in the
//! store's table: deleting it leaves the child running.
//!
//! `terminal-control` answers as for a process on no terminal, which every process is until WaOS
//! keeps terminals: no size, no changes of it, and line editing and echo left as they are.

use std::path::Path;
use std::sync::Arc;

use futures::channel::mpsc;
use waos_capabilities::{InstalledCommands, ProgramOutput};
use wasmtime::component::{
    Access, Accessor, HasData, Linker, Resource, ResourceTable, StreamReader,
};

use super::pipes::OutputPipes;
use super::{Child, Command, Terminal};
use crate::bindings::wasdk::platform::machines::{ExitStatus, TerminalSize};
use crate::bindings::wasdk::platform::processes::{
    self, HostCommand, HostCommandWithStore, HostProcess, HostProcessWithStore, HostTerminal,
    HostTerminalWithStore, HostWithStore, ProcessSignal, StartError,
};
use crate::bindings::wasdk::platform::terminal_control;
use crate::compiler::Compiler;
use crate::files::mount_host::FolderToMount;
use crate::files::{Descriptor, ErrorCode, MountKind};
use crate::machines::Machine;
use crate::running::{ChildStart, ExitStatus as End, ProcessInstances, start_child};
use crate::source_lines::ComponentFile;
use crate::stream::{Chunks, stream_of_chunks};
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
    /// Resolves once the child's code is loaded, off the instance's thread, instantiated and
    /// about to run.
    async fn start(
        accessor: &Accessor<T, Self>,
        command: Resource<Command>,
    ) -> wasmtime::Result<Result<Resource<Child>, StartError>> {
        let prepared = accessor.with(|mut access| -> wasmtime::Result<_> {
            let context = access.get();
            let command = context.table.get(&command)?;
            Ok(prepare(command, context.instances).map(|prepared| {
                let instances = Arc::clone(context.instances);
                (prepared, instances)
            }))
        })?;
        let (prepared, instances) = match prepared {
            Ok(prepared) => prepared,
            Err(refused) => return Ok(Err(refused)),
        };
        let Prepared { name, start } = prepared;
        let commands = instances.environment.commands.clone();
        let compiler = instances.compiler.clone();
        let code =
            tokio::task::spawn_blocking(move || code_of(commands.as_deref(), &compiler, name));
        let code = match code.await {
            Ok(Ok(code)) => code,
            Ok(Err(refused)) => return Ok(Err(refused)),
            Err(error) => return Ok(Err(StartError::Failed(format!("{error}")))),
        };
        let pipes = OutputPipes::new();
        let process = match start_child(&instances, start(code, pipes.written)).await {
            Ok(process) => process,
            Err(refused) => return Ok(Err(refused)),
        };
        let child = Child {
            process,
            stdout: Some(pipes.stdout),
            stderr: Some(pipes.stderr),
        };
        accessor.with(|mut access| Ok(Ok(access.get().table.push(child)?)))
    }
}

/// A command's code, as its app's install compiled it.
struct Code {
    component: wasmtime::component::Component,
    name: String,
    file: ComponentFile,
}

/// What a command is started with, but its code, which is loaded after, and where it writes.
struct Prepared {
    /// Its name in `/bin`.
    name: String,
    start: Box<dyn FnOnce(Code, Arc<dyn ProgramOutput>) -> ChildStart + Send>,
}

/// What `command` is started with, as a child of the process `parent` runs: why not, where its
/// file is no command, a folder it was added is no longer one or is at a path it has already, or
/// it is on a terminal.
fn prepare(command: &Command, parent: &ProcessInstances) -> Result<Prepared, StartError> {
    let name = command.name.clone().map_err(StartError::NotACommand)?;
    let folders = command.folders.clone()?;
    let namespace = parent.namespace_of_child(command.inherited);
    if let Some(taken) = namespace.path_taken(&folders) {
        return Err(StartError::PathTaken(taken.display().to_string()));
    }
    if command.on_terminal {
        return Err(StartError::Failed(
            "WaOS keeps no terminals yet: start it with streams".to_owned(),
        ));
    }
    let (arguments, variables) = (command.arguments.clone(), command.variables.clone());
    let working_directory = command.working_directory.clone();
    let inherited = command.inherited;
    let machines = command.machines.clone();
    let input = command.input.clone();
    let start = move |code: Code, output: Arc<dyn ProgramOutput>| ChildStart {
        component: code.component,
        name: code.name,
        file: code.file,
        arguments,
        variables,
        working_directory,
        inherited,
        folders,
        machines,
        input,
        output,
    };
    Ok(Prepared {
        name,
        start: Box::new(start),
    })
}

/// The code of the command `name`, as the installed `commands` say it now, its app's install
/// having compiled it, loaded by `compiler`: `not-a-command` where no installed app declares it
/// any more. Blocks while the code maps.
fn code_of(
    commands: Option<&dyn InstalledCommands>,
    compiler: &Compiler,
    name: String,
) -> Result<Code, StartError> {
    let installed = commands
        .map(InstalledCommands::commands)
        .unwrap_or_default()
        .into_iter()
        .find(|command| command.name == name)
        .ok_or_else(|| StartError::NotACommand(format!("no installed app declares {name}")))?;
    let component = compiler
        .load(&installed.code)
        .map_err(|error| StartError::Failed(format!("loading {name}: {error}")))?;
    Ok(Code {
        component,
        name,
        file: ComponentFile::at(&installed.component),
    })
}

impl HostCommand for ProcessesCtx<'_> {
    /// A file anywhere but `/bin` is no command: its start answers `not-a-command`.
    fn new(&mut self, file: Resource<Descriptor>) -> wasmtime::Result<Resource<Command>> {
        let name = match self.table.get(&file)? {
            Descriptor::File(opened) if opened.mount().kind == MountKind::Command => {
                let at = &opened.mount().at;
                Ok(at
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned())
            }
            _ => Err("only a command in /bin starts".to_owned()),
        };
        Ok(self.table.push(Command::new(name))?)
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

    fn inherit_folders(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.inherited.folders = true;
        Ok(())
    }

    fn inherit_variables(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.inherited.variables = true;
        Ok(())
    }

    fn inherit_grants(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.inherited.grants = true;
        Ok(())
    }

    fn inherit_machines(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.inherited.machines = true;
        Ok(())
    }

    /// Mounted at once in the command's files, so the folder held now is the one it gets; a
    /// path a folder was added at before is `path-taken` at the start, and a folder that is not
    /// one of the machine's, or a path that is no absolute path of names, fails it.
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
        command.folders = match mounted {
            Ok(_) => return Ok(()),
            Err(ErrorCode::Exist) => Err(StartError::PathTaken(path)),
            Err(code) => Err(StartError::Failed(format!(
                "the folder at {path}: {code:?}"
            ))),
        };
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

    /// Put on `terminal`: its start is refused until WaOS keeps terminals.
    fn set_terminal(
        &mut self,
        command: Resource<Command>,
        _terminal: Resource<Terminal>,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&command)?.on_terminal = true;
        Ok(())
    }

    fn drop(&mut self, command: Resource<Command>) -> wasmtime::Result<()> {
        self.table.delete(command)?;
        Ok(())
    }
}

impl<T: ProcessesCtxView + 'static> HostCommandWithStore<T> for HasProcesses {
    /// Read as the child reads it, a write at a time: what its parent writes waits until the
    /// child reads, as in a pipe. Each child started from the command reads the same input, as
    /// two children handed one descriptor do.
    fn set_stdin(
        mut access: Access<T, Self>,
        command: Resource<Command>,
        input: StreamReader<u8>,
    ) -> wasmtime::Result<()> {
        let (written, read) = mpsc::channel(0);
        input.pipe(&mut access, Chunks::new(written))?;
        access.get().table.get_mut(&command)?.input = StandardInput::piped(read);
        Ok(())
    }
}

impl HostProcess for ProcessesCtx<'_> {
    fn signal(&mut self, child: Resource<Child>, signal: ProcessSignal) -> wasmtime::Result<()> {
        self.table.get(&child)?.process.signal(signal.into());
        Ok(())
    }

    /// Leaves the child running, until its parent ends; what it writes from now on goes nowhere.
    fn drop(&mut self, child: Resource<Child>) -> wasmtime::Result<()> {
        self.table.delete(child)?;
        Ok(())
    }
}

impl<T: ProcessesCtxView + 'static> HostProcessWithStore<T> for HasProcesses {
    async fn wait(
        accessor: &Accessor<T, Self>,
        child: Resource<Child>,
    ) -> wasmtime::Result<ExitStatus> {
        let ended = accessor.with(|mut access| -> wasmtime::Result<_> {
            Ok(access.get().table.get(&child)?.process.wait())
        })?;
        Ok(exit_status_of(ended.await))
    }

    fn stdout(
        mut access: Access<T, Self>,
        child: Resource<Child>,
    ) -> wasmtime::Result<Option<StreamReader<u8>>> {
        let stdout = access.get().table.get_mut(&child)?.stdout.take();
        stdout
            .map(|written| stream_of_chunks(access, written))
            .transpose()
    }

    fn stderr(
        mut access: Access<T, Self>,
        child: Resource<Child>,
    ) -> wasmtime::Result<Option<StreamReader<u8>>> {
        let stderr = access.get().table.get_mut(&child)?.stderr.take();
        stderr
            .map(|written| stream_of_chunks(access, written))
            .transpose()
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
        _process: Resource<Child>,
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
