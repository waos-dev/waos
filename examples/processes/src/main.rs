//! A program that starts a command as a process of its own: `echo-command`, whose file it holds
//! at `/commands/echo-command.wasm`, in the way its first argument names, then says how it ended.
//!
//! - `piped`: with two arguments and the variables `GREETING` and `EXIT_CODE`, its streams piped;
//!   writes it two lines and closes its input.
//! - `folder`: with the folder the program holds at `/granted` added at `/work`, reading `note`
//!   there.
//! - `unadded`: reading `/granted/note`, which the program holds, with nothing added.
//! - `inherited`: the same, given the program's grants.
//! - `killed`: piped, its input left open, and killed.
//! - `running`: piped, its input left open, so it runs until the program ends; says `started`
//!   once it has.
//!
//! It prints each line the command wrote as `command: <line>`, then `ended: <how>`.
//!
//! ```text
//! cargo build -p processes --target wasm32-wasip3
//! ```

use wasdk::filesystem::{Descriptor, DescriptorFlags, OpenFlags, PathFlags};
use wasdk::machines::{ExitStatus, Pipes};
use wasdk::preopens;
use wasdk::processes::{self, Command, Process, ProcessSignal, Stdio};

/// The command's file, from the root.
const COMMAND: &str = "commands/echo-command.wasm";

#[wasdk::main]
async fn main() {
    let root = root();
    let file = open(&root, COMMAND, OpenFlags::empty()).await;
    let command = Command::new(&file);
    match std::env::args().nth(1).as_deref() {
        Some("piped") => piped(&command).await,
        Some("folder") => with_a_folder(&root, &command).await,
        Some("unadded") => read_granted(&command).await,
        Some("inherited") => {
            command.inherit_grants();
            read_granted(&command).await;
        }
        Some("killed") => killed(&command).await,
        Some("running") => running(&command).await,
        other => println!("unknown: {other:?}"),
    }
}

async fn piped(command: &Command) {
    command.add_argument("one");
    command.add_argument("two");
    command.set_variable("GREETING", "hello");
    command.set_variable("EXIT_CODE", "3");
    let (process, pipes) = start(command).await;
    say_what_it_writes(&process, pipes, &["first", "second"]).await;
}

async fn with_a_folder(root: &Descriptor, command: &Command) {
    let granted = open(root, "granted", OpenFlags::DIRECTORY).await;
    command.add_folder("/work", &granted);
    command.set_variable("READ", "/work/note");
    let (process, pipes) = start(command).await;
    say_what_it_writes(&process, pipes, &[]).await;
}

async fn read_granted(command: &Command) {
    command.set_variable("READ", "/granted/note");
    let (process, pipes) = start(command).await;
    say_what_it_writes(&process, pipes, &[]).await;
}

async fn killed(command: &Command) {
    let (process, _left_open) = start(command).await;
    process.signal(ProcessSignal::Kill);
    println!("ended: {}", ended(process.wait().await));
}

async fn running(command: &Command) {
    let (process, _left_open) = start(command).await;
    println!("started");
    println!("ended: {}", ended(process.wait().await));
}

/// Starts `command` piped.
async fn start(command: &Command) -> (Process, Pipes) {
    let (process, pipes) = processes::start(command, Stdio::Piped)
        .await
        .expect("the command starts");
    (process, pipes.expect("its pipes"))
}

/// Writes each of `lines` to the process's input, then closes it, while reading what it writes
/// to its end; says each line of that, then how it ended.
async fn say_what_it_writes(process: &Process, pipes: Pipes, lines: &[&str]) {
    let output = pipes.output().expect("its output");
    let input: Vec<u8> = lines
        .iter()
        .flat_map(|line| format!("{line}\n").into_bytes())
        .collect();
    wasdk::spawn(async move {
        if !input.is_empty() {
            pipes.write(input).await.expect("it takes its input");
        }
        pipes.close_input();
    });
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
