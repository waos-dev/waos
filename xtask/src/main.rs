//! `cargo xtask <task>`, the repository's own chores:
//!
//! - `sync-wit` copies `wit/` into each crate that generates bindings from it, replacing the
//!   copy there, and generates the WIT's value types as plain Rust in `waos-capabilities` with the
//!   engine's conversions to its own (`wit_types`), after any change to `wit/`.
//! - `check-wit-versions` fails when a WIT package changed since the last release under the
//!   same version, which CI runs on every change.
//! - `altstore-source` writes WaOS's AltStore source for a release, from its `.ipa`
//!   (`altstore_source`), which the release workflow attaches to the release.

use std::process::ExitCode;

use std::path::PathBuf;

use xtask::wit_copies::COPIES;
use xtask::{altstore_source, wit_types, wit_versions};

const USAGE: &str = "usage: cargo xtask sync-wit | check-wit-versions \
    | altstore-source --ipa <file> --tag <tag> --date <ISO 8601> --out <file>";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.split_first() {
        Some((task, [])) if task == "sync-wit" => sync_wit(),
        Some((task, [])) if task == "check-wit-versions" => check_wit_versions(),
        Some((task, options)) if task == "altstore-source" => write_altstore_source(options),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

/// Copies `wit/` again into every crate that carries a copy, and generates its plain types and
/// their conversions again, saying each file made.
fn sync_wit() -> ExitCode {
    let root = xtask::workspace_root();
    for copy in &COPIES {
        if let Err(error) = copy.sync(&root) {
            eprintln!("copying {} to {}: {error}", copy.source, copy.destination);
            return ExitCode::FAILURE;
        }
        println!("copied {} to {}", copy.source, copy.destination);
    }
    if let Err(error) = wit_types::sync(&root) {
        eprintln!("generating the WIT's plain types: {error:#}");
        return ExitCode::FAILURE;
    }
    println!(
        "generated {} and {}",
        wit_types::TYPES,
        wit_types::CONVERSIONS
    );
    ExitCode::SUCCESS
}

/// Writes the AltStore source of the release `options` name: `--ipa`, `--tag`, `--date`, `--out`.
fn write_altstore_source(options: &[String]) -> ExitCode {
    let value = |name: &str| {
        let at = options.iter().position(|option| option == name)?;
        options.get(at + 1)
    };
    let (Some(ipa), Some(tag), Some(date), Some(out)) = (
        value("--ipa"),
        value("--tag"),
        value("--date"),
        value("--out"),
    ) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let out = PathBuf::from(out);
    match altstore_source::write(&PathBuf::from(ipa), tag, date, &out) {
        Ok(()) => {
            println!("wrote {}", out.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("writing the AltStore source: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Names every WIT package that changed since the last release under the same version, and fails
/// if there is one; before the first release there is nothing to compare.
fn check_wit_versions() -> ExitCode {
    let root = xtask::workspace_root();
    let comparison = wit_versions::compare_with_last_release(&root);
    match comparison {
        Ok(None) => {
            println!("no release tag yet: nothing to compare");
            ExitCode::SUCCESS
        }
        Ok(Some((tag, changed))) if changed.is_empty() => {
            println!("every WIT package is as {tag} has it, or under a new version");
            ExitCode::SUCCESS
        }
        Ok(Some((tag, changed))) => {
            for package in &changed {
                eprintln!(
                    "{package} changed since {tag} under the same version: give it a new one"
                );
            }
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("comparing the WIT with the last release's: {error}");
            ExitCode::FAILURE
        }
    }
}
