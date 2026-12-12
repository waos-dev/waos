//! Thin binary entry point for `waos-app`.
//!
//! On Windows, `windows_subsystem = "windows"` suppresses a stray console window while
//! `#[waft::main]` still attaches to the parent terminal when launched from a shell.
#![windows_subsystem = "windows"]

#[cfg(not(target_os = "android"))]
fn main() {
    waos_app::main();
}

#[cfg(target_os = "android")]
fn main() {}
