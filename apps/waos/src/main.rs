//! Thin unified entry point for `waos`.
//!
//! On desktop hosts, CLI subcommands (`run`, `pack`, `install`, `uninstall`, `list`, `source`,
//! `repo`, `help`) dispatch directly to `waos_cli` without initializing Waft or a display server.
//! Every other invocation boots the Waft GUI shell.
//!
//! On Windows, `windows_subsystem = "windows"` suppresses a stray console window while
//! `#[waft::main]` still attaches to the parent terminal when launched from a shell.
#![windows_subsystem = "windows"]

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn main() -> std::process::ExitCode {
    if let Some(first) = std::env::args().nth(1)
        && waos_cli::is_cli_subcommand(&first)
    {
        return waos_cli::run_from_env();
    }
    waos_app::main();
    std::process::ExitCode::SUCCESS
}

#[cfg(target_os = "ios")]
fn main() {
    waos_app::main();
}

#[cfg(target_os = "android")]
fn main() {}
