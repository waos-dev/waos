//! A program that starts a command as a process of its own: `echo`, an installed app's command at
//! `/bin/echo` (`echo-command`'s), in the way its first argument names, then says how it ended.
//!
//! - `piped`: with two arguments and the variables `GREETING` and `EXIT_CODE`, two lines as its
//!   input, its output read.
//! - `pipeline`: two of it, the first's output the second's input, as a shell's `a | b`.
//! - `folder`: with the folder the program holds at `/granted` added at `/work`, reading `note`
//!   there.
//! - `unadded`: reading `/granted/note`, which the program holds, with nothing added.
//! - `uninherited`: given nothing of the program's: reading `/data/note`, saying `GREETING`, and
//!   `/bin/processes` (this program's) saying the machines it holds.
//! - `inherited-folders`: given the program's folders, reading `/data/note` and writing
//!   `/tmp/shared`, which the program reads after.
//! - `added-at-inherited`: given the program's folders, with `/granted` added at `/data`, which
//!   it has already, saying why it does not start.
//! - `added-twice`: with `/granted` added at `/work` twice, saying why it does not start.
//! - `added-at-bin`: with `/granted` added at `/bin`, the system's, saying why it does not start.
//! - `added-beside-inherited`: given the program's folders, with `/granted` added at `/work`,
//!   reading `note` there.
//! - `inherited-variables`: given the program's variables, saying `GREETING`.
//! - `inherited-grants`: `/bin/processes`, given the program's grants, saying where its
//!   clipboard-write permission stands.
//! - `inherited-machines`: `/bin/processes`, given the program's machines, saying the machines
//!   it holds.
//! - `killed`: its input left open, and killed.
//! - `running`: its input left open, so it runs until the program ends; says `started` once it
//!   has.
//! - `exit-code`: with `EXIT_CODE` 3, the program exiting with the code the command exits with.
//! - `not-in-bin`: `/granted/note`, a file outside `/bin`, started as a command, saying why it
//!   does not start.
//! - `null`: reading `/dev/null` and writing to it.
//! - `variables`: `/bin/env` (`environment`'s), with `HOME` set, saying the variables it reads.
//!
//! It prints each line the command wrote as `command: <line>`, then `ended: <how>`. Started as
//! `/bin/processes`, `machines` says the machines it holds and `clipboard-write` where that
//! permission stands.
//!
//! ```text
//! cargo build -p processes --target wasm32-wasip3
//! ```

use wasdk::filesystem::{Descriptor, DescriptorFlags, OpenFlags, PathFlags};
use wasdk::machines::{self, ExitStatus};
use wasdk::permissions::{self, State};
use wasdk::preopens;
use wasdk::processes::{self, Command, Process, ProcessSignal};
use wasdk::{StreamWriter, wit_stream};

/// The command's file, from the root.
const COMMAND: &str = "bin/echo";

/// This program's own command's file, from the root, which says what it holds.
const THIS_PROGRAM: &str = "bin/processes";

#[wasdk::main]
async fn main() {
    let root = root();
    let file = open(&root, COMMAND, OpenFlags::empty()).await;
    let command = Command::new(&file);
    match std::env::args().nth(1).as_deref() {
        Some("piped") => piped(&command).await,
        Some("pipeline") => pipeline(&file).await,
        Some("folder") => with_a_folder(&root, &command).await,
        Some("unadded") => read_granted(&command).await,
        Some("uninherited") => uninherited(&root, &command).await,
        Some("inherited-folders") => inherited_folders(&root, &command).await,
        Some("added-at-inherited") => {
            command.inherit_folders();
            add_granted(&root, &command, "/data").await;
            say_why_refused(&command).await;
        }
        Some("added-twice") => {
            add_granted(&root, &command, "/work").await;
            add_granted(&root, &command, "/work").await;
            say_why_refused(&command).await;
        }
        Some("added-at-bin") => {
            add_granted(&root, &command, "/bin").await;
            say_why_refused(&command).await;
        }
        Some("added-beside-inherited") => {
            command.inherit_folders();
            add_granted(&root, &command, "/work").await;
            command.set_variable("READ", "/work/note");
            say_what_it_writes(&start(&command).await, None).await;
        }
        Some("inherited-variables") => {
            command.inherit_variables();
            let process = start(&command).await;
            say_what_it_writes(&process, None).await;
        }
        Some("inherited-grants") => {
            let command = this_program(&root, "clipboard-write").await;
            command.inherit_grants();
            say_what_it_writes(&start(&command).await, None).await;
        }
        Some("inherited-machines") => {
            let command = this_program(&root, "machines").await;
            command.inherit_machines();
            say_what_it_writes(&start(&command).await, None).await;
        }
        Some("machines") => say_machines(),
        Some("clipboard-write") => say_clipboard_write(),
        Some("killed") => killed(&command).await,
        Some("running") => running(&command).await,
        Some("exit-code") => exit_code(&command).await,
        Some("not-in-bin") => not_in_bin(&root).await,
        Some("null") => null(&command).await,
        Some("variables") => variables(&root).await,
        other => println!("unknown: {other:?}"),
    }
}

async fn piped(command: &Command) {
    command.add_argument("one");
    command.add_argument("two");
    command.set_variable("GREETING", "hello");
    command.set_variable("EXIT_CODE", "3");
    let input = input_of(command, &["first", "second"]);
    let process = start(command).await;
    say_what_it_writes(&process, Some(input)).await;
}

/// `echo-command | echo-command`: the first echoes two lines, which the second echoes again.
async fn pipeline(file: &Descriptor) {
    let first = Command::new(file);
    let input = input_of(&first, &["first", "second"]);
    let first = start(&first).await;
    let second = Command::new(file);
    second.set_stdin(first.stdout().expect("the first's output"));
    let second = start(&second).await;
    say_what_it_writes(&second, Some(input)).await;
    println!("first ended: {}", ended(first.wait().await));
}

async fn with_a_folder(root: &Descriptor, command: &Command) {
    let granted = open(root, "granted", OpenFlags::DIRECTORY).await;
    command.add_folder("/work", &granted);
    command.set_variable("READ", "/work/note");
    let process = start(command).await;
    say_what_it_writes(&process, None).await;
}

async fn read_granted(command: &Command) {
    command.set_variable("READ", "/granted/note");
    let process = start(command).await;
    say_what_it_writes(&process, None).await;
}

async fn uninherited(root: &Descriptor, command: &Command) {
    command.set_variable("READ", "/data/note");
    say_what_it_writes(&start(command).await, None).await;
    let machines = this_program(root, "machines").await;
    say_what_it_writes(&start(&machines).await, None).await;
}

async fn inherited_folders(root: &Descriptor, command: &Command) {
    command.inherit_folders();
    command.set_variable("READ", "/data/note");
    command.set_variable("WRITE", "/tmp/shared");
    say_what_it_writes(&start(command).await, None).await;
    let shared = open(root, "tmp/shared", OpenFlags::empty()).await;
    let (contents, read) = shared.read_via_stream(0);
    let contents = contents.collect().await;
    read.await.expect("the file is read");
    println!("shared: {}", String::from_utf8_lossy(&contents));
}

/// Adds the folder the program holds at `/granted` to `command` at `path`.
async fn add_granted(root: &Descriptor, command: &Command, path: &str) {
    let granted = open(root, "granted", OpenFlags::DIRECTORY).await;
    command.add_folder(path, &granted);
}

/// Starts `command`, saying why it does not start.
async fn say_why_refused(command: &Command) {
    match processes::start(command).await {
        Ok(_) => println!("started"),
        Err(refused) => println!("refused: {refused:?}"),
    }
}

/// This program, started as the command `/bin/processes` with `argument`.
async fn this_program(root: &Descriptor, argument: &str) -> Command {
    let file = open(root, THIS_PROGRAM, OpenFlags::empty()).await;
    let command = Command::new(&file);
    command.add_argument(argument);
    command
}

/// Says the machines this process holds, by name.
fn say_machines() {
    let held: Vec<String> = machines::get_machines()
        .map(|machines| machines.granted())
        .unwrap_or_default()
        .iter()
        .map(|machine| machine.name())
        .collect();
    println!("machines: {held:?}");
}

/// Says where this process's clipboard-write permission stands.
fn say_clipboard_write() {
    let state = match permissions::clipboard_write().state() {
        State::NotAsked => "not asked",
        State::Granted => "granted",
        State::Denied => "denied",
    };
    println!("clipboard-write: {state}");
}

async fn killed(command: &Command) {
    let _left_open = input_of(command, &[]);
    let process = start(command).await;
    process.signal(ProcessSignal::Kill);
    println!("ended: {}", ended(process.wait().await));
}

async fn running(command: &Command) {
    let _left_open = input_of(command, &[]);
    let process = start(command).await;
    println!("started");
    println!("ended: {}", ended(process.wait().await));
}

async fn exit_code(command: &Command) {
    command.set_variable("EXIT_CODE", "3");
    let process = start(command).await;
    let output = process.stdout().expect("its output");
    let _written = output.collect().await;
    if let ExitStatus::Exited(code) = process.wait().await {
        std::process::exit(code.cast_signed());
    }
}

async fn not_in_bin(root: &Descriptor) {
    let file = open(root, "granted/note", OpenFlags::empty()).await;
    match processes::start(&Command::new(&file)).await {
        Ok(_) => println!("started"),
        Err(refused) => println!("refused: {refused:?}"),
    }
}

async fn null(command: &Command) {
    command.set_variable("READ", "/dev/null");
    command.set_variable("WRITE", "/dev/null");
    let process = start(command).await;
    say_what_it_writes(&process, None).await;
}

async fn variables(root: &Descriptor) {
    let file = open(root, "bin/env", OpenFlags::empty()).await;
    let command = Command::new(&file);
    command.set_variable("HOME", "/work");
    let process = start(&command).await;
    say_what_it_writes(&process, None).await;
}

async fn start(command: &Command) -> Process {
    processes::start(command).await.expect("the command starts")
}

/// What `command` reads: a stream set as its input, and `lines` to write to it, each ending in a
/// newline.
fn input_of(command: &Command, lines: &[&str]) -> Input {
    let (writer, reader) = wit_stream::new::<u8>();
    command.set_stdin(reader);
    let lines = lines
        .iter()
        .flat_map(|line| format!("{line}\n").into_bytes())
        .collect();
    (writer, lines)
}

/// A process's input: the stream it reads, and what to write to it.
type Input = (StreamWriter<u8>, Vec<u8>);

/// Writes what `input` holds to its stream, then closes it, while reading what the process writes
/// to its output; says each line of that, then how it ended.
async fn say_what_it_writes(process: &Process, input: Option<Input>) {
    let output = process.stdout().expect("its output");
    if let Some((mut writer, lines)) = input {
        wasdk::spawn(async move {
            let left = writer.write_all(lines).await;
            assert!(left.is_empty(), "it takes its input");
        });
    }
    let written = output.collect().await;
    for line in String::from_utf8_lossy(&written).lines() {
        println!("command: {line}");
    }
    println!("ended: {}", ended(process.wait().await));
}

fn ended(status: ExitStatus) -> String {
    match status {
        ExitStatus::Exited(code) => format!("exited {code}"),
        ExitStatus::Signaled(signal) => format!("signaled {signal}"),
        ExitStatus::Unknown => "unknown".to_owned(),
    }
}

/// The root `/`, the folder the program is given, which its other folders open from.
fn root() -> Descriptor {
    preopens::get_directories()
        .into_iter()
        .find_map(|(folder, path)| (path == "/").then_some(folder))
        .expect("the root is preopened")
}

async fn open(root: &Descriptor, path: &str, flags: OpenFlags) -> Descriptor {
    root.open_at(
        PathFlags::empty(),
        path.to_owned(),
        flags,
        DescriptorFlags::READ,
    )
    .await
    .unwrap_or_else(|error| panic!("{path} opens: {error:?}"))
}
