//! Thin unified entry point for `waos`.
//!
//! On desktop hosts, CLI subcommands (`run`, `pack`, `install`, `uninstall`, `list`, `source`,
//! `repo`, `help`) dispatch directly to `waos_cli` without initializing Waft or a display server.
//! Every other invocation boots the Waft GUI shell.
//!
//! On Windows, `windows_subsystem = "windows"` suppresses a stray console window; launched from a
//! shell, a CLI subcommand attaches to the parent terminal before it prints, as `#[waft::main]`
//! attaches the GUI.
#![windows_subsystem = "windows"]

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn main() -> std::process::ExitCode {
    if let Some(first) = std::env::args().nth(1)
        && waos_cli::is_cli_subcommand(&first)
    {
        #[cfg(target_os = "windows")]
        waos_app::os::attach_to_parent_console();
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
