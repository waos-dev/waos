//! A program that starts commands with `wasdk::process`, `std::process`'s API: `echo`, an
//! installed app's command at `/bin/echo` (`echo-command`'s), found by its name, in the way its
//! first argument names.
//!
//! - `found`: `echo` with an argument, found along `PATH`.
//! - `output`: `echo` exiting with code 3, its output collected and the code it exited with.
//! - `pipeline`: `echo | echo`, as a shell's `ls | grep`: two lines written to the first, whose
//!   output is the second's input.
//! - `inherited`: `echo` given the program's variables and folders, saying `GREETING` and
//!   reading `/data/note`.
//! - `unknown`: a name no command has, saying why it does not start.
//! - `inherited-output`: two `echo`s at once, their output the program's own, beside a line the
//!   program prints itself, then how each ended.
//! - `null-output`: `echo`, its output set to go nowhere, then how it ended.
//! - `inherited-input`: this program again, as the command `commands`, given two lines as its
//!   input, with `echo-own-input`: it starts `echo` on its own input and output.
//! - `cleared`: `env`, its parent's variables inherited and one set, then cleared, and one set
//!   after.
//!
//! It prints each line a command wrote to it as `command: <line>`, then `ended: <how>`; a
//! command's output inherited shows as it wrote it.
//!
//! ```text
//! cargo build -p commands --target wasm32-wasip3
//! ```

use std::io;

use wasdk::process::{Command, Output, Stdio};

#[wasdk::main]
async fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("found") => say(Command::new("echo").arg("hello").output().await?),
        Some("output") => {
            let output = Command::new("echo").env("EXIT_CODE", "3").output().await?;
            println!("code: {:?}", output.status.code());
        }
        Some("pipeline") => pipeline().await?,
        Some("inherited") => {
            let mut echo = Command::new("echo");
            echo.inherit_variables()
                .inherit_folders()
                .env("READ", "/data/note");
            say(echo.output().await?);
        }
        Some("unknown") => match Command::new("no-such-command").spawn().await {
            Ok(_) => println!("started"),
            Err(error) => println!("error: {:?}", error.kind()),
        },
        Some("inherited-output") => inherited_output().await?,
        Some("null-output") => {
            let mut echo = Command::new("echo");
            echo.arg("hello").stdout(Stdio::null());
            println!("ended: {}", echo.status().await?);
        }
        Some("inherited-input") => inherited_input().await?,
        Some("echo-own-input") => {
            let mut echo = Command::new("echo");
            echo.stdin(Stdio::inherit()).stdout(Stdio::inherit());
            println!("echo ended: {}", echo.status().await?);
        }
        Some("cleared") => {
            let mut env = Command::new("env");
            env.inherit_variables()
                .env("DROPPED", "set before")
                .env_clear()
                .env("KEPT", "set after");
            say(env.output().await?);
        }
        other => println!("unknown: {other:?}"),
    }
    Ok(())
}

/// `echo | echo`: the first echoes the two lines its parent writes, which the second echoes again.
async fn pipeline() -> io::Result<()> {
    let mut first = Command::new("echo")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .await?;
    let mut input = first.stdin.take().expect("its input is piped");
    // Written beside the reading: each line the first echoes waits until the second reads it.
    wasdk::spawn(async move {
        let left = input.write_all(b"first\nsecond\n".to_vec()).await;
        assert!(left.is_empty(), "it takes its input");
    });
    let second = Command::new("echo")
        .stdin(first.stdout.take().expect("its output"))
        .output()
        .await?;
    say(second);
    println!("first ended: {}", first.wait().await?);
    Ok(())
}

/// Two `echo`s at once, each writing its argument to the program's own output, while the
/// program prints a line of its own; then how each ended.
async fn inherited_output() -> io::Result<()> {
    let mut first = Command::new("echo")
        .arg("first")
        .stdout(Stdio::inherit())
        .spawn()
        .await?;
    let mut second = Command::new("echo")
        .arg("second")
        .stdout(Stdio::inherit())
        .spawn()
        .await?;
    println!("the program's own");
    println!("first ended: {}", first.wait().await?);
    println!("second ended: {}", second.wait().await?);
    Ok(())
}

/// This program as `commands echo-own-input`, given two lines as its input: its `echo` reads them
/// from it, and writes to its output, which is said here.
async fn inherited_input() -> io::Result<()> {
    let mut commands = Command::new("commands")
        .arg("echo-own-input")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .await?;
    let mut input = commands.stdin.take().expect("its input is piped");
    // Written beside the reading: `echo` writes before it reads, and waits until it is read.
    wasdk::spawn(async move {
        let left = input.write_all(b"first\nsecond\n".to_vec()).await;
        assert!(left.is_empty(), "it takes its input");
    });
    say(commands.wait_with_output().await?);
    Ok(())
}

/// Says each line `output` holds, then how its command ended.
fn say(output: Output) {
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        println!("command: {line}");
    }
    println!("ended: {}", output.status);
}
