//! A command an app starts as a process of its own, an ordinary WASI command with nothing of
//! wasdk: in order, it says each argument after its name, the variable `GREETING`, its working
//! directory, what it reads of the file `READ` names, or why it reads nothing, and whether it
//! wrote `written` to the file `WRITE` names, or why it did not; then echoes
//! each line of its input until the input ends, and exits with the code `EXIT_CODE` gives, 0
//! without one.
//!
//! It prints each as `what: result`.
//!
//! ```text
//! cargo build -p echo-command --target wasm32-wasip3
//! ```

use std::io::BufRead as _;
use std::{env, fs, io, process};

fn main() {
    for argument in env::args().skip(1) {
        println!("argument: {argument}");
    }
    println!(
        "variable: {}",
        env::var("GREETING").unwrap_or_else(|_| "unset".to_owned())
    );
    match env::current_dir() {
        Ok(folder) => println!("working directory: {}", folder.display()),
        Err(error) => println!("working directory: {}", error.kind()),
    }
    if let Ok(path) = env::var("READ") {
        match fs::read_to_string(&path) {
            Ok(read) => println!("read: {read}"),
            Err(error) => println!("read: {:?}", error.kind()),
        }
    }
    if let Ok(path) = env::var("WRITE") {
        match fs::write(&path, "written") {
            Ok(()) => println!("wrote: done"),
            Err(error) => println!("wrote: {:?}", error.kind()),
        }
    }
    for line in io::stdin().lock().lines() {
        match line {
            Ok(line) => println!("input: {line}"),
            Err(error) => println!("input: {:?}", error.kind()),
        }
    }
    let code = env::var("EXIT_CODE")
        .ok()
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    process::exit(code);
}
