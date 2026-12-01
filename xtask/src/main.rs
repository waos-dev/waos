//! `cargo xtask <task>`, the repository's own chores:
//!
//! - `sync-wit` copies `wit/` into each crate that generates bindings from it, replacing the
//!   copy there, and generates the WIT's value types as plain Rust in `waos-capabilities` with the
//!   engine's conversions to its own (`wit_types`), after any change to `wit/`.
//! - `check-wit-versions` fails when a WIT package changed since the last release under the
//!   same version, which CI runs on every change.
//! - `built-in-apps add <source> [--id <id>] [--publisher <key>]` adds to WaOS's list of built-in
//!   apps the app a source lists at its latest version, as a concrete entry; `built-in-apps
//!   --target <triple>` builds them for a target, as WaOS's build does first
//!   (`built_in_apps`).

use std::process::ExitCode;

use xtask::wit_copies::COPIES;
use xtask::{built_in_apps, wit_types, wit_versions};

const USAGE: &str = "usage: cargo xtask sync-wit | check-wit-versions \
                     | built-in-apps add <source> [--id <id>] [--publisher <key>] \
                     | built-in-apps --target <triple>";

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("sync-wit") => sync_wit(),
        Some("check-wit-versions") => check_wit_versions(),
        Some("built-in-apps") => built_in_apps(std::env::args().skip(2).collect()),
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

/// `built-in-apps`: `add` writes an entry to the list, `--target` builds the list for a target.
fn built_in_apps(arguments: Vec<String>) -> ExitCode {
    let root = xtask::workspace_root();
    let flag = |name: &str| {
        (arguments.iter().position(|argument| argument == name))
            .and_then(|at| arguments.get(at + 1))
            .cloned()
    };
    let done = match arguments.first().map(String::as_str) {
        Some("add") => {
            let Some(source) = arguments.get(1) else {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            };
            let added = (|| {
                let id = flag("--id").map(|id| id.parse()).transpose()?;
                let publisher = flag("--publisher").map(|key| key.parse()).transpose()?;
                built_in_apps::add(&root, source, id.as_ref(), publisher.as_ref())
            })();
            added.map(|entry| {
                println!(
                    "added {} from {}, signed with the key {}",
                    entry.id, entry.package, entry.publisher
                );
            })
        }
        _ => match flag("--target") {
            Some(target) => built_in_apps::build(&root, &target).map(|_| ()),
            None => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        },
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("built-in apps: {error:#}");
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
