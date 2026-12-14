//! Standard Rust `std` binary compiled for `wasm32-wasip3` (no manual `wit-bindgen`).
//! Exercises `std::env`, `std::fs`, `std::io`, `std::time`, and `println!` against WaOS bridges.

use std::io::Read;
use std::time::UNIX_EPOCH;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--exit")
        && let Some(code) = args.get(pos + 1).and_then(|s| s.parse::<i32>().ok())
    {
        std::process::exit(code);
    }
    if let Some(pos) = args.iter().position(|a| a == "--remove-dir-all")
        && let Some(target) = args.get(pos + 1)
    {
        match std::fs::remove_dir_all(target) {
            Ok(()) => {
                println!("remove_dir_all=ok");
                return;
            }
            Err(err) => {
                eprintln!("remove_dir_all_err={err}");
                std::process::exit(1);
            }
        }
    }
    println!("args={args:?}");

    if let Ok(val) = std::env::var("WAOS_GREETING") {
        println!("env={val}");
    }

    let secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("epoch_secs={secs}");

    let mut stdin_text = String::new();
    if std::io::stdin().read_to_string(&mut stdin_text).is_ok() && !stdin_text.is_empty() {
        println!("stdin={}", stdin_text.trim());
    }

    if let Ok(content) = std::fs::read_to_string("/home/input.txt") {
        println!("read={}", content.trim());
    }

    if let Err(err) = std::fs::write("/home/output.txt", "written by rust std\n") {
        eprintln!("write_err={err}");
    } else {
        println!("write=ok");
    }
}
