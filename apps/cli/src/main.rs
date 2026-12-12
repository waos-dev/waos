//! Lightweight headless CLI binary (`waos-headless`) with zero GUI dependencies.

use std::process::ExitCode;

fn main() -> ExitCode {
    waos_cli::run_from_env()
}
