//! Reusable headless CLI library for WaOS (`waos run`, `pack`, `install`, `uninstall`, `list`,
//! `source`, `repo index`, `repo serve`).
//!
//! Embedded directly into the unified desktop `waos` binary (zero GUI initialization when invoked
//! with a CLI subcommand) and also exposed standalone as `waos-headless` for pure-CLI CI containers.

mod args;
mod ext;
mod packages;
mod prompter;
mod runner;
mod serve;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub use args::is_cli_subcommand;
pub use waos_cap_packages::SourcesConfig;

/// Resolves WaOS's persistent state directory (`~/.waos` or `<temp>/waos`).
pub fn default_state_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".waos"))
        .unwrap_or_else(|| std::env::temp_dir().join("waos"))
}

/// Resolves WaOS's default installed-packages directory (`<state_root>/packages`).
pub fn default_packages_dir(state_root: &Path) -> PathBuf {
    state_root.join("packages")
}

/// Entry point running the CLI synchronously on a fresh Tokio multi-thread runtime using
/// `std::env::args().skip(1)`.
pub fn run_from_env() -> ExitCode {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    runtime.block_on(run_args(std::env::args().skip(1)))
}

/// Executes one CLI invocation asynchronously and returns the process exit code.
pub async fn run_args(args: impl IntoIterator<Item = String>) -> ExitCode {
    let command = match args::parse_args(args) {
        Ok(args::ParseOutcome::Command(cmd)) => cmd,
        Ok(args::ParseOutcome::Help(text)) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(msg) => {
            eprint!("{msg}");
            return ExitCode::from(2);
        }
    };

    match command {
        args::Command::Run(cfg) => match runner::run_target(cfg).await {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        args::Command::Pack(cfg) => report_unit(packages::pack_command(cfg)),
        args::Command::Install(cfg) => report_unit(packages::install_command(cfg).await),
        args::Command::Uninstall(cfg) => report_unit(packages::uninstall_command(cfg).await),
        args::Command::List(cfg) => report_unit(packages::list_command(cfg).await),
        args::Command::Source(cmd) => report_unit(packages::source_command(cmd).await),
        args::Command::Repo(args::RepoCommand::Index { dir }) => {
            report_unit(packages::repo_index_command(&dir).map(|_| ()))
        }
        args::Command::Repo(args::RepoCommand::Serve { dir, bind, port }) => {
            report_unit(serve::serve_repo(&dir, &bind, port).await)
        }
        args::Command::Ext(cmd) => report_unit(ext::ext_command(cmd)),
    }
}

fn report_unit(res: Result<(), String>) -> ExitCode {
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
