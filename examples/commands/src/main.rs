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
//!
//! It prints each line a command wrote as `command: <line>`, then `ended: <how>`.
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
        other => println!("unknown: {other:?}"),
    }
    Ok(())
}

/// `echo | echo`: the first echoes the two lines its parent writes, which the second echoes again.
async fn pipeline() -> io::Result<()> {
    let mut first = Command::new("echo").stdin(Stdio::piped()).spawn().await?;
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

/// Says each line `output` holds, then how its command ended.
fn say(output: Output) {
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        println!("command: {line}");
    }
    println!("ended: {}", output.status);
}
