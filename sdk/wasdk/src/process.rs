//! Starting commands as child processes, with `std::process`'s API over [`processes`]: code
//! written for `std` changes its `use` and awaits.
//!
//! What WaOS does differently, each said where it shows:
//! - **Calls are awaited**, as `tokio::process` and `async-process` are: [`Command::spawn`],
//!   [`Command::output`], [`Command::status`] and [`Child::wait`]. Code that cannot await
//!   blocks with [`block_on`](crate::block_on): `wasdk::block_on(command.output())`.
//! - **A child reaches nothing unless added**, where `std` hands it the parent's variables: the
//!   `inherit_*` methods give it each kind of its parent's things whole, [`Command::add_folder`]
//!   and [`Command::add_machine`] one at a time.
//! - **Its output and errors are always streams its parent may read**, [`Child::stdout`] and
//!   [`Child::stderr`]: read, or the child waits as it writes; dropped, what it writes goes
//!   nowhere. So there is no `Command::stdout`; [`Command::stdin`] takes [`Stdio`]'s `null`,
//!   `piped`, or another child's output.
//!
//! The invariant: a [`Command`] holds only what it was told, and makes a new
//! [`processes::Command`] at each start, so it can start again; a stream set as its input is
//! read by the one child it starts next.
//!
//! ```ignore
//! use wasdk::process::{Command, Stdio};
//!
//! let mut ls = Command::new("ls").arg("/data").spawn().await?;
//! let grep = Command::new("grep")
//!     .arg("notes")
//!     .stdin(ls.stdout.take().expect("its output"))
//!     .output()
//!     .await?;
//! println!("{}", String::from_utf8_lossy(&grep.stdout));
//! ```

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::future::{Future, poll_fn};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::{Pin, pin};
use std::task::{Context, Poll};

use crate::filesystem::{Descriptor, DescriptorFlags, ErrorCode, OpenFlags, PathFlags};
use crate::machines::{self, Machine};
use crate::processes::{self, StartError};
use crate::{StreamReader, StreamWriter, preopens, wit_stream};

/// A signal [`Child::signal`] sends.
pub use crate::processes::ProcessSignal;

/// Where `PATH` leads when neither the command nor its parent sets one: the installed commands.
const DEFAULT_PATH: &str = "/bin";

/// A command to start, built as `std::process::Command` is: each method adds to it and answers
/// it, so calls chain, and [`spawn`](Command::spawn), [`output`](Command::output) or
/// [`status`](Command::status) starts it.
///
/// ```ignore
/// let output = Command::new("echo").arg("hello").output().await?;
/// assert_eq!(output.stdout, b"hello\n");
/// ```
#[derive(Debug)]
pub struct Command {
    program: OsString,
    arguments: Vec<OsString>,
    variables: Vec<(OsString, OsString)>,
    working_directory: Option<PathBuf>,
    folders: Vec<(PathBuf, Descriptor)>,
    machines: Vec<Machine>,
    inherited: Inherited,
    stdin: Stdio,
}

/// Which kinds of its parent's things a command is given whole.
#[derive(Debug, Default)]
struct Inherited {
    folders: bool,
    variables: bool,
    grants: bool,
    machines: bool,
}

impl Command {
    /// The command `program`, as `execvp` finds one: a name without `/` is searched for along
    /// `PATH`, the command's own if [`env`](Command::env) sets it, else its parent's, else
    /// `/bin`, where installed apps' commands are; a path is used as it is, from the parent's
    /// working folder.
    ///
    /// It starts with no arguments, no variables and none of its parent's folders, grants or
    /// machines, and reads nothing.
    ///
    /// ```ignore
    /// let echo = Command::new("echo"); // `/bin/echo`
    /// let tool = Command::new("/data/tools/convert");
    /// ```
    pub fn new(program: impl AsRef<OsStr>) -> Command {
        Command {
            program: program.as_ref().to_owned(),
            arguments: Vec::new(),
            variables: Vec::new(),
            working_directory: None,
            folders: Vec::new(),
            machines: Vec::new(),
            inherited: Inherited::default(),
            stdin: Stdio::null(),
        }
    }

    /// Adds an argument after its name, passed as it is.
    ///
    /// ```ignore
    /// Command::new("ls").arg("-l").arg("/data");
    /// ```
    pub fn arg(&mut self, argument: impl AsRef<OsStr>) -> &mut Command {
        self.arguments.push(argument.as_ref().to_owned());
        self
    }

    /// Adds each of `arguments`, in order.
    ///
    /// ```ignore
    /// Command::new("ls").args(["-l", "/data"]);
    /// ```
    pub fn args<I, S>(&mut self, arguments: I) -> &mut Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for argument in arguments {
            self.arg(argument);
        }
        self
    }

    /// Sets a variable; set again, the last value holds, and it wins over one inherited.
    ///
    /// ```ignore
    /// Command::new("make").env("CC", "clang");
    /// ```
    pub fn env(&mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Command {
        self.variables
            .push((name.as_ref().to_owned(), value.as_ref().to_owned()));
        self
    }

    /// Sets each of `variables`, as [`env`](Command::env).
    ///
    /// ```ignore
    /// Command::new("make").envs([("CC", "clang"), ("CFLAGS", "-O2")]);
    /// ```
    pub fn envs<I, K, V>(&mut self, variables: I) -> &mut Command
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        for (name, value) in variables {
            self.env(name, value);
        }
        self
    }

    /// The folder it starts in, a path among the folders it is given.
    ///
    /// ```ignore
    /// Command::new("ls").inherit_folders().current_dir("/data");
    /// ```
    pub fn current_dir(&mut self, folder: impl AsRef<Path>) -> &mut Command {
        self.working_directory = Some(folder.as_ref().to_owned());
        self
    }

    /// What it reads as its standard input: nothing, as it starts, a stream its parent writes,
    /// or another stream, such as another child's output.
    ///
    /// ```ignore
    /// let mut ls = Command::new("ls").spawn().await?;
    /// Command::new("grep").arg("notes").stdin(ls.stdout.take().expect("its output"));
    /// ```
    pub fn stdin(&mut self, input: impl Into<Stdio>) -> &mut Command {
        self.stdin = input.into();
        self
    }

    /// Gives it every folder its parent sees, its own `/data`, `/cache` and `/tmp` too, shared,
    /// now and later (`fdio_spawn`'s `CLONE_NAMESPACE`).
    pub fn inherit_folders(&mut self) -> &mut Command {
        self.inherited.folders = true;
        self
    }

    /// Gives it its parent's variables; those set with [`env`](Command::env) win over them.
    ///
    /// ```ignore
    /// Command::new("make").inherit_variables().env("CC", "clang");
    /// ```
    pub fn inherit_variables(&mut self) -> &mut Command {
        self.inherited.variables = true;
        self
    }

    /// Gives it the permissions the user gave the app, live, including kinds added later.
    pub fn inherit_grants(&mut self) -> &mut Command {
        self.inherited.grants = true;
        self
    }

    /// Gives it the machines its parent holds, now and later.
    pub fn inherit_machines(&mut self) -> &mut Command {
        self.inherited.machines = true;
        self
    }

    /// Gives it `folder`, which it sees at `path`, writable only where its parent's is. The
    /// command keeps the folder for each start; to give it to another command, open it again.
    ///
    /// A path it has already, inherited, added before, or the system's `/bin` or `/dev`, makes
    /// its start fail with [`io::ErrorKind::AlreadyExists`].
    ///
    /// ```ignore
    /// let project = root.open_at(PathFlags::empty(), "data/project".into(), OpenFlags::DIRECTORY, DescriptorFlags::READ).await?;
    /// Command::new("ls").add_folder("/project", project).current_dir("/project");
    /// ```
    pub fn add_folder(&mut self, path: impl AsRef<Path>, folder: Descriptor) -> &mut Command {
        self.folders.push((path.as_ref().to_owned(), folder));
        self
    }

    /// Gives it `machine`, one its parent holds. The command keeps it for each start.
    pub fn add_machine(&mut self, machine: Machine) -> &mut Command {
        self.machines.push(machine);
        self
    }

    /// Starts it as a child of this process, and answers the child as soon as it has started.
    ///
    /// It fails with [`io::ErrorKind::NotFound`] where the program is not found,
    /// [`io::ErrorKind::PermissionDenied`] where the file found is no command WaOS runs, and
    /// [`io::ErrorKind::AlreadyExists`] where a folder was added at a path the child has.
    ///
    /// ```ignore
    /// let mut child = Command::new("echo").stdin(Stdio::piped()).spawn().await?;
    /// ```
    pub async fn spawn(&mut self) -> io::Result<Child> {
        let file = self.open_program().await?;
        let command = processes::Command::new(&file);
        self.describe(&command)?;
        let stdin = self.stdin.set_for(&command);
        let process = processes::start(&command)
            .await
            .map_err(|error| start_error(&self.program, error))?;
        Ok(Child {
            stdin,
            stdout: process.stdout(),
            stderr: process.stderr(),
            process,
        })
    }

    /// Starts it, reads its output and errors to their end, and waits for it to end. Its input
    /// is closed first where it was [`Stdio::piped`].
    ///
    /// ```ignore
    /// let output = Command::new("echo").arg("hello").output().await?;
    /// assert!(output.status.success());
    /// ```
    pub async fn output(&mut self) -> io::Result<Output> {
        self.spawn().await?.wait_with_output().await
    }

    /// Starts it and waits for it to end; what it writes goes nowhere, as with `std`'s
    /// `Stdio::null()`: WaOS shows a child's output only through its parent.
    ///
    /// ```ignore
    /// let status = Command::new("make").inherit_folders().status().await?;
    /// assert!(status.success());
    /// ```
    pub async fn status(&mut self) -> io::Result<ExitStatus> {
        let mut child = self.spawn().await?;
        child.stdout = None;
        child.stderr = None;
        child.wait().await
    }

    /// The program's file, found as [`Command::new`] says.
    async fn open_program(&self) -> io::Result<Descriptor> {
        let root = root()?;
        let program = Path::new(&self.program);
        if self.program.as_encoded_bytes().contains(&b'/') {
            let path = std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("/"))
                .join(program);
            return open_file(&root, &path).await.map_err(io::Error::from);
        }
        let search_path = self.search_path();
        // `std::env::split_paths` is unsupported on WASI: entries are split on `:`, as POSIX's.
        let folders = text(&search_path)?.split(':');
        for folder in folders.filter(|folder| !folder.is_empty()) {
            match open_file(&root, &Path::new(folder).join(program)).await {
                Ok(file) => return Ok(file),
                Err(OpenError::Code(ErrorCode::NoEntry | ErrorCode::NotDirectory)) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no command {} along PATH", self.program.display()),
        ))
    }

    /// The `PATH` a name is searched for along: the command's own, else its parent's, else
    /// `/bin`.
    fn search_path(&self) -> OsString {
        self.variables
            .iter()
            .rev()
            .find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_else(|| DEFAULT_PATH.into())
    }

    /// Tells `command` everything this one was told but its input.
    fn describe(&self, command: &processes::Command) -> io::Result<()> {
        for argument in &self.arguments {
            command.add_argument(text(argument)?);
        }
        for (name, value) in &self.variables {
            command.set_variable(text(name)?, text(value)?);
        }
        if let Some(folder) = &self.working_directory {
            command.set_working_directory(text(folder.as_os_str())?);
        }
        let Inherited {
            folders,
            variables,
            grants,
            machines,
        } = self.inherited;
        if folders {
            command.inherit_folders();
        }
        if variables {
            command.inherit_variables();
        }
        if grants {
            command.inherit_grants();
        }
        if machines {
            command.inherit_machines();
        }
        for (path, folder) in &self.folders {
            command.add_folder(text(path.as_os_str())?, folder);
        }
        for machine in &self.machines {
            command.add_machine(machine);
        }
        Ok(())
    }
}

/// What a child reads as its standard input, given to [`Command::stdin`].
///
/// ```ignore
/// Command::new("cat").stdin(Stdio::null());                           // reads nothing
/// Command::new("cat").stdin(Stdio::piped());                          // its parent writes
/// Command::new("cat").stdin(ls.stdout.take().expect("its output"));  // another child's output
/// ```
#[derive(Debug)]
pub struct Stdio(Input);

#[derive(Debug)]
enum Input {
    Null,
    Piped,
    Stream(StreamReader<u8>),
}

impl Stdio {
    /// Nothing: it reads the end of its input at once.
    pub fn null() -> Stdio {
        Stdio(Input::Null)
    }

    /// A stream its parent writes, [`Child::stdin`], until the parent drops it.
    pub fn piped() -> Stdio {
        Stdio(Input::Piped)
    }

    /// Sets this as `command`'s input; answers the writer of a piped one. A stream is set once:
    /// the next start reads nothing.
    fn set_for(&mut self, command: &processes::Command) -> Option<StreamWriter<u8>> {
        match std::mem::replace(&mut self.0, Input::Null) {
            Input::Null => None,
            Input::Piped => {
                self.0 = Input::Piped;
                let (writer, reader) = wit_stream::new::<u8>();
                command.set_stdin(reader);
                Some(writer)
            }
            Input::Stream(input) => {
                command.set_stdin(input);
                None
            }
        }
    }
}

/// A stream as a child's input: another child's output, or a file's read stream.
impl From<StreamReader<u8>> for Stdio {
    fn from(input: StreamReader<u8>) -> Stdio {
        Stdio(Input::Stream(input))
    }
}

/// A started child, as `std::process::Child`: its input, output and errors are fields, taken
/// with `Option::take` where they go elsewhere.
///
/// Dropping it leaves it running until its parent ends; what it writes then goes nowhere.
///
/// ```ignore
/// let mut child = Command::new("echo").stdin(Stdio::piped()).spawn().await?;
/// let mut input = child.stdin.take().expect("piped");
/// input.write_all(b"hello\n".to_vec()).await;
/// drop(input);
/// let output = child.wait_with_output().await?;
/// ```
#[derive(Debug)]
pub struct Child {
    /// What it reads, where its command's input was [`Stdio::piped`]; dropping it ends its input.
    pub stdin: Option<StreamWriter<u8>>,
    /// What it writes to its standard output: unread, it waits as it writes; dropped, what it
    /// writes goes nowhere. None for a child on a terminal.
    pub stdout: Option<StreamReader<u8>>,
    /// What it writes to its standard error, as [`stdout`](Child::stdout).
    pub stderr: Option<StreamReader<u8>>,
    process: processes::Process,
}

impl Child {
    /// Waits for it to end, and answers how it ended; a stopped child has not ended. Its input
    /// is closed first, so a child reading it to its end can.
    ///
    /// It does not read the child's output: read [`stdout`](Child::stdout) and
    /// [`stderr`](Child::stderr), or drop them, or the child may wait on them forever.
    ///
    /// ```ignore
    /// let mut child = Command::new("true").spawn().await?;
    /// child.stdout = None;
    /// assert!(child.wait().await?.success());
    /// ```
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.stdin = None;
        Ok(ExitStatus(self.process.wait().await))
    }

    /// Closes its input, reads its output and errors to their end, and waits for it to end. An
    /// output already taken reads as empty.
    pub async fn wait_with_output(mut self) -> io::Result<Output> {
        self.stdin = None;
        let (stdout, stderr) = both(
            read_to_end(self.stdout.take()),
            read_to_end(self.stderr.take()),
        )
        .await;
        let status = self.wait().await?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Kills it, as `std`'s `kill` does; a child that has ended is left as it is. Never fails:
    /// the `Result` is `std`'s.
    pub fn kill(&mut self) -> io::Result<()> {
        self.signal(ProcessSignal::Kill);
        Ok(())
    }

    /// Sends it `signal`: [`ProcessSignal::Stop`] and [`ProcessSignal::Continue`] freeze and
    /// thaw it and its children, as Ctrl-Z and `fg` do.
    ///
    /// ```ignore
    /// child.signal(ProcessSignal::Interrupt);
    /// ```
    pub fn signal(&self, signal: ProcessSignal) {
        self.process.signal(signal);
    }
}

/// How a child ended, as `std::process::ExitStatus`.
///
/// ```ignore
/// let status = Command::new("false").status().await?;
/// assert_eq!(status.code(), Some(1));
/// ```
#[derive(Clone, Debug)]
pub struct ExitStatus(machines::ExitStatus);

impl ExitStatus {
    /// Whether it exited with code 0.
    pub fn success(&self) -> bool {
        matches!(self.0, machines::ExitStatus::Exited(0))
    }

    /// The code it exited with; none where a signal ended it, or the machine never said.
    pub fn code(&self) -> Option<i32> {
        match self.0 {
            machines::ExitStatus::Exited(code) => Some(code.cast_signed()),
            _ => None,
        }
    }

    /// The signal that ended it, by its name without `SIG`, such as `KILL`.
    pub fn signal(&self) -> Option<&str> {
        match &self.0 {
            machines::ExitStatus::Signaled(name) => Some(name),
            _ => None,
        }
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            machines::ExitStatus::Exited(code) => write!(formatter, "exit status: {code}"),
            machines::ExitStatus::Signaled(name) => write!(formatter, "signal: {name}"),
            machines::ExitStatus::Unknown => write!(formatter, "unknown exit status"),
        }
    }
}

/// A child's output and errors, read to their end, and how it ended, as
/// `std::process::Output`.
#[derive(Clone, Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Everything `stream` holds, until its writer is gone; nothing for none.
async fn read_to_end(stream: Option<StreamReader<u8>>) -> Vec<u8> {
    match stream {
        Some(stream) => stream.collect().await,
        None => Vec::new(),
    }
}

/// What `first` and `second` answer, each run to its end at once with the other, so a child
/// writing to one stream while its parent waits on the other goes on.
async fn both<A: Future, B: Future>(first: A, second: B) -> (A::Output, B::Output) {
    let (mut first, mut second) = (pin!(first), pin!(second));
    let (mut first_answer, mut second_answer) = (None, None);
    poll_fn(|context| {
        if first_answer.is_none() {
            first_answer = poll_ready(first.as_mut(), context);
        }
        if second_answer.is_none() {
            second_answer = poll_ready(second.as_mut(), context);
        }
        if first_answer.is_some() && second_answer.is_some() {
            Poll::Ready(
                first_answer
                    .take()
                    .zip(second_answer.take())
                    .expect("both answered"),
            )
        } else {
            Poll::Pending
        }
    })
    .await
}

/// What `future` answers, if it has.
fn poll_ready<F: Future>(future: Pin<&mut F>, context: &mut Context<'_>) -> Option<F::Output> {
    match future.poll(context) {
        Poll::Ready(answer) => Some(answer),
        Poll::Pending => None,
    }
}

/// The root `/`, which every path of this process opens from.
fn root() -> io::Result<Descriptor> {
    preopens::get_directories()
        .into_iter()
        .find_map(|(folder, path)| (path == "/").then_some(folder))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "this process has no root `/`"))
}

/// Why a program's file did not open.
enum OpenError {
    Code(ErrorCode),
    Path(io::Error),
}

/// Opens the file at the absolute `path` to read.
async fn open_file(root: &Descriptor, path: &Path) -> Result<Descriptor, OpenError> {
    let from_root = text(path.as_os_str()).map_err(OpenError::Path)?;
    root.open_at(
        PathFlags::SYMLINK_FOLLOW,
        from_root.trim_start_matches('/').to_owned(),
        OpenFlags::empty(),
        DescriptorFlags::READ,
    )
    .await
    .map_err(OpenError::Code)
}

impl From<OpenError> for io::Error {
    fn from(error: OpenError) -> io::Error {
        match error {
            OpenError::Path(error) => error,
            OpenError::Code(code) => {
                let kind = match code {
                    ErrorCode::NoEntry => io::ErrorKind::NotFound,
                    ErrorCode::Access | ErrorCode::NotPermitted => io::ErrorKind::PermissionDenied,
                    ErrorCode::NotDirectory => io::ErrorKind::NotADirectory,
                    ErrorCode::IsDirectory => io::ErrorKind::IsADirectory,
                    _ => io::ErrorKind::Other,
                };
                io::Error::new(kind, format!("the command's file did not open: {code:?}"))
            }
        }
    }
}

/// `start`'s error as `std`'s kinds: a file that is no command as one without leave to run,
/// `EACCES`; a path taken as `EEXIST`.
fn start_error(program: &OsStr, error: StartError) -> io::Error {
    let program = program.display();
    match error {
        StartError::NotACommand(reason) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{program} is no command: {reason}"),
        ),
        StartError::PathTaken(path) => io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{program} has a folder at {path} already"),
        ),
        StartError::Failed(reason) => {
            io::Error::other(format!("{program} did not start: {reason}"))
        }
    }
}

/// `text` as WIT's `string`, which is UTF-8.
fn text(text: &OsStr) -> io::Result<&str> {
    text.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not UTF-8", text.display()),
        )
    })
}
