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
//! - **A stream is only ever a child's input**: [`Stdio`] is `null`, `piped`, `inherit`, or a
//!   stream for [`Command::stdin`], such as another child's output, where `std` takes a file.
//!
//! The invariant: a [`Command`] holds only what it was told, and makes a new
//! [`processes::Command`] at each start, so it can start again; a stream set as its input is
//! read by the one child it starts next.
//!
//! ```ignore
//! use wasdk::process::{Command, Stdio};
//!
//! let mut ls = Command::new("ls").arg("/data").stdout(Stdio::piped()).spawn().await?;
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

use crate::bindings::wasi::cli::types::ErrorCode as OutputError;
use crate::bindings::wasi::cli::{stderr, stdin, stdout};
use crate::filesystem::{Descriptor, DescriptorFlags, ErrorCode, OpenFlags, PathFlags};
use crate::machines::{self, Machine};
use crate::processes::{self, StartError};
use crate::{FutureReader, StreamReader, StreamWriter, preopens, wit_stream};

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
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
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
    /// machines; its input, output and errors are `std`'s: the app's own where it is
    /// [spawned](Command::spawn), and none, collected and collected where its
    /// [output](Command::output) is.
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
            stdin: None,
            stdout: None,
            stderr: None,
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

    /// What it reads as its standard input: the app's own, as [`spawn`](Command::spawn) and
    /// [`status`](Command::status) give it; nothing, as [`output`](Command::output) gives it; a
    /// stream its parent writes; or another stream, such as another child's output.
    ///
    /// ```ignore
    /// let mut ls = Command::new("ls").stdout(Stdio::piped()).spawn().await?;
    /// Command::new("grep").arg("notes").stdin(ls.stdout.take().expect("its output"));
    /// ```
    pub fn stdin(&mut self, input: impl Into<Stdio>) -> &mut Command {
        self.stdin = Some(input.into());
        self
    }

    /// Where its standard output goes: to the app's own, as [`spawn`](Command::spawn) and
    /// [`status`](Command::status) send it; to its parent, in [`Child::stdout`], as
    /// [`output`](Command::output) sends it; or nowhere. A stream is no place for it: its start
    /// fails with [`io::ErrorKind::InvalidInput`].
    ///
    /// ```ignore
    /// let mut ls = Command::new("ls").stdout(Stdio::piped()).spawn().await?;
    /// let listing = ls.stdout.take().expect("piped");
    /// ```
    pub fn stdout(&mut self, output: impl Into<Stdio>) -> &mut Command {
        self.stdout = Some(output.into());
        self
    }

    /// Where its standard error goes, as [`stdout`](Command::stdout) says.
    ///
    /// ```ignore
    /// let status = Command::new("make").stderr(Stdio::null()).status().await?;
    /// ```
    pub fn stderr(&mut self, errors: impl Into<Stdio>) -> &mut Command {
        self.stderr = Some(errors.into());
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

    /// Clears the variables set so far and stops it inheriting its parent's, as `std`'s
    /// `env_clear` does: it gets only WaOS's standard variables, `HOME`, `USER`, `PATH`, and
    /// `TMPDIR` where it has a `/tmp`, under those set after.
    ///
    /// ```ignore
    /// Command::new("env").inherit_variables().env_clear().env("LANG", "C");
    /// ```
    pub fn env_clear(&mut self) -> &mut Command {
        self.variables.clear();
        self.inherited.variables = false;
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
    /// Its input, output and errors are the app's own unless set, as `std`'s are.
    ///
    /// ```ignore
    /// let mut child = Command::new("echo").stdin(Stdio::piped()).spawn().await?;
    /// ```
    pub async fn spawn(&mut self) -> io::Result<Child> {
        self.start(Defaults::INHERITED).await
    }

    /// Starts it, reads its output and errors to their end, and waits for it to end. Its input
    /// is closed first where it was [`Stdio::piped`]. Unless set, as `std`'s, it reads nothing,
    /// and its output and errors are collected.
    ///
    /// ```ignore
    /// let output = Command::new("echo").arg("hello").output().await?;
    /// assert!(output.status.success());
    /// ```
    pub async fn output(&mut self) -> io::Result<Output> {
        self.start(Defaults::COLLECTED)
            .await?
            .wait_with_output()
            .await
    }

    /// Starts it and waits for it to end. Its input, output and errors are the app's own unless
    /// set, as `std`'s are; what it writes to one set to [`Stdio::piped`] goes nowhere.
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

    /// Starts it as [`spawn`](Command::spawn) says, each standard stream not set as `defaults`
    /// says.
    async fn start(&mut self, defaults: Defaults) -> io::Result<Child> {
        let stdout = destination(&self.stdout, defaults.output)?;
        let stderr = destination(&self.stderr, defaults.output)?;
        let file = self.open_program().await?;
        let command = processes::Command::new(&file);
        self.describe(&command)?;
        let stdin = (self.stdin.as_mut())
            .map_or_else(defaults.input, Stdio::for_one_start)
            .set_as_input(&command);
        let process = processes::start(&command)
            .await
            .map_err(|error| start_error(&self.program, error))?;
        let (stdout, stdout_written) = stdout.send(process.stdout(), stdout::write_via_stream);
        let (stderr, stderr_written) = stderr.send(process.stderr(), stderr::write_via_stream);
        Ok(Child {
            stdin,
            stdout,
            stderr,
            inherited_output: stdout_written.into_iter().chain(stderr_written).collect(),
            process,
        })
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

    /// Tells `command` everything this one was told but its standard streams.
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

/// A child's standard input, output or errors, given to [`Command::stdin`],
/// [`Command::stdout`] and [`Command::stderr`].
///
/// ```ignore
/// Command::new("cat").stdin(Stdio::null());                           // reads nothing
/// Command::new("cat").stdin(Stdio::piped());                          // its parent writes
/// Command::new("cat").stdin(ls.stdout.take().expect("its output"));  // another child's output
/// Command::new("cat").stdout(Stdio::inherit());                       // to the app's own output
/// ```
#[derive(Debug)]
pub struct Stdio(Kind);

#[derive(Debug)]
enum Kind {
    Null,
    Piped,
    Inherit,
    Stream(StreamReader<u8>),
}

impl Stdio {
    /// Nothing: as input, it reads the end of it at once; as output, what it writes goes
    /// nowhere, and it never waits to write it.
    ///
    /// ```ignore
    /// Command::new("make").stdout(Stdio::null());
    /// ```
    pub fn null() -> Stdio {
        Stdio(Kind::Null)
    }

    /// A stream between it and its parent: its input, [`Child::stdin`], which the parent writes
    /// until it drops it; its output, [`Child::stdout`], or errors, [`Child::stderr`], which the
    /// parent reads.
    ///
    /// ```ignore
    /// let mut child = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().await?;
    /// ```
    pub fn piped() -> Stdio {
        Stdio(Kind::Piped)
    }

    /// The app's own: its input, shared, so what the child reads the app does not; or its
    /// output or errors, where what the child writes goes on as it writes, beside what the app
    /// and its other children write there, as WaOS takes it.
    ///
    /// ```ignore
    /// let status = Command::new("make").stderr(Stdio::inherit()).status().await?;
    /// ```
    pub fn inherit() -> Stdio {
        Stdio(Kind::Inherit)
    }

    /// This for one start, leaving what the next start is given: the same, but for a stream,
    /// which one child reads, leaving nothing.
    fn for_one_start(&mut self) -> Stdio {
        match &self.0 {
            Kind::Null => Stdio::null(),
            Kind::Piped => Stdio::piped(),
            Kind::Inherit => Stdio::inherit(),
            Kind::Stream(_) => std::mem::replace(self, Stdio::null()),
        }
    }

    /// Sets this as `command`'s input; answers the writer of a piped one.
    fn set_as_input(self, command: &processes::Command) -> Option<StreamWriter<u8>> {
        match self.0 {
            Kind::Null => None,
            Kind::Piped => {
                let (writer, reader) = wit_stream::new::<u8>();
                command.set_stdin(reader);
                Some(writer)
            }
            Kind::Inherit => {
                // The future says only whether reading the app's input failed, which the child
                // sees as the end of its own.
                let (input, _read) = stdin::read_via_stream();
                command.set_stdin(input);
                None
            }
            Kind::Stream(input) => {
                command.set_stdin(input);
                None
            }
        }
    }

    /// Where this sends output.
    fn destination(&self) -> io::Result<Destination> {
        match self.0 {
            Kind::Null => Ok(Destination::Null),
            Kind::Piped => Ok(Destination::Piped),
            Kind::Inherit => Ok(Destination::Inherit),
            Kind::Stream(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a stream is a child's input, not where its output goes",
            )),
        }
    }
}

/// A stream as a child's input: another child's output, or a file's read stream.
impl From<StreamReader<u8>> for Stdio {
    fn from(input: StreamReader<u8>) -> Stdio {
        Stdio(Kind::Stream(input))
    }
}

/// Where a child's output or errors go: [`Stdio`] without a stream.
#[derive(Clone, Copy)]
enum Destination {
    Null,
    Piped,
    Inherit,
}

impl Destination {
    /// Sends `stream`, what the child writes, here: answers it where its parent reads it, and
    /// `write_to_own`'s copy where it goes to the app's own.
    fn send(
        self,
        stream: Option<StreamReader<u8>>,
        write_to_own: fn(StreamReader<u8>) -> OutputCopy,
    ) -> (Option<StreamReader<u8>>, Option<OutputCopy>) {
        match self {
            Destination::Null => (None, None),
            Destination::Piped => (stream, None),
            Destination::Inherit => (None, stream.map(write_to_own)),
        }
    }
}

/// WaOS copying what a child writes to the app's own output or errors: done once all of it has
/// gone.
type OutputCopy = FutureReader<Result<(), OutputError>>;

/// Where `stdio`, as a command's output or errors, sends them; `default` where it was not set.
fn destination(stdio: &Option<Stdio>, default: Destination) -> io::Result<Destination> {
    stdio.as_ref().map_or(Ok(default), Stdio::destination)
}

/// What a start gives each standard stream a command was not given, as `std`'s calls do.
#[derive(Clone, Copy)]
struct Defaults {
    input: fn() -> Stdio,
    output: Destination,
}

impl Defaults {
    /// [`Command::spawn`]'s and [`Command::status`]'s: the app's own input, output and errors.
    const INHERITED: Defaults = Defaults {
        input: Stdio::inherit,
        output: Destination::Inherit,
    };

    /// [`Command::output`]'s: no input, and its output and errors collected.
    const COLLECTED: Defaults = Defaults {
        input: Stdio::null,
        output: Destination::Piped,
    };
}

/// A started child, as `std::process::Child`: its input, output and errors are fields, taken
/// with `Option::take` where they go elsewhere.
///
/// Dropping it leaves it running until its parent ends; what it writes then goes nowhere.
///
/// ```ignore
/// let mut child = Command::new("echo").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().await?;
/// let mut input = child.stdin.take().expect("piped");
/// input.write_all(b"hello\n".to_vec()).await;
/// drop(input);
/// let output = child.wait_with_output().await?;
/// ```
#[derive(Debug)]
pub struct Child {
    /// What it reads, where its command's input was [`Stdio::piped`]; dropping it ends its input.
    pub stdin: Option<StreamWriter<u8>>,
    /// What it writes to its standard output, where its command's was [`Stdio::piped`]: unread,
    /// it waits as it writes; dropped, what it writes goes nowhere.
    pub stdout: Option<StreamReader<u8>>,
    /// What it writes to its standard error, as [`stdout`](Child::stdout).
    pub stderr: Option<StreamReader<u8>>,
    /// Its output and errors [inherited](Stdio::inherit) as WaOS writes them to the app's own,
    /// each done once all the child wrote has gone.
    inherited_output: Vec<OutputCopy>,
    process: processes::Process,
}

impl Child {
    /// Waits for it to end, and answers how it ended; a stopped child has not ended. Its input
    /// is closed first, so a child reading it to its end can; its output and errors
    /// [inherited](Stdio::inherit) have all reached the app's own when it answers.
    ///
    /// It does not read the child's output: read [`stdout`](Child::stdout) and
    /// [`stderr`](Child::stderr), or drop them, or the child may wait on them forever.
    ///
    /// ```ignore
    /// let mut child = Command::new("true").spawn().await?;
    /// assert!(child.wait().await?.success());
    /// ```
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.stdin = None;
        let status = ExitStatus(self.process.wait().await);
        for copy in self.inherited_output.drain(..) {
            // An error is the app's own output's, not the child's, which ended as it ended.
            let _ = copy.await;
        }
        Ok(status)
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
