//! A program that starts a command as a process of its own: `echo`, an installed app's command at
//! `/bin/echo` (`echo-command`'s), in the way its first argument names, then says how it ended.
//!
//! - `piped`: with two arguments and the variables `GREETING` and `EXIT_CODE`, two lines as its
//!   input, its output read.
//! - `pipeline`: two of it, the first's output the second's input, as a shell's `a | b`.
//! - `folder`: with the folder the program holds at `/granted` added at `/work`, reading `note`
//!   there.
//! - `unadded`: reading `/granted/note`, which the program holds, with nothing added.
//! - `inherited`: the same, given the program's grants.
//! - `killed`: its input left open, and killed.
//! - `running`: its input left open, so it runs until the program ends; says `started` once it
//!   has.
//! - `exit-code`: with `EXIT_CODE` 3, the program exiting with the code the command exits with.
//! - `not-in-bin`: `/granted/note`, a file outside `/bin`, started as a command, saying why it
//!   does not start.
//! - `null`: reading `/dev/null` and writing to it.
//! - `variables`: `/bin/env` (`environment`'s), with `HOME` set, saying the variables it reads.
//!
//! It prints each line the command wrote as `command: <line>`, then `ended: <how>`.
//!
//! ```text
//! cargo build -p processes --target wasm32-wasip3
//! ```

use wasdk::filesystem::{Descriptor, DescriptorFlags, OpenFlags, PathFlags};
use wasdk::machines::ExitStatus;
use wasdk::preopens;
use wasdk::processes::{self, Command, Process, ProcessSignal};
use wasdk::{StreamWriter, wit_stream};

/// The command's file, from the root.
const COMMAND: &str = "bin/echo";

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
        Some("inherited") => {
            command.inherit_grants();
            read_granted(&command).await;
        }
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
