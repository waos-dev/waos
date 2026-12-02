//! `examples/processes` under the test shell, starting `examples/echo-command` as a process of
//! its own: its pipes, how it ended, a folder added, nothing of the program reached unless added,
//! the program's grants given, and a kill.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use waos_capabilities::{FileSystemGrant, Mount};
use waos_engine::{ExitStatus, ProgramEnvironment};

use crate::test_shell::{
    RecordedOutput, TestGrants, TestShell, config, engine_with_shell, printing_to, within,
};

#[test]
fn a_piped_process_reads_what_its_starter_writes_and_its_starter_reads_what_it_writes() {
    let output = run("piped");
    assert_eq!(
        written_by_the_command(&output),
        [
            "argument: one",
            "argument: two",
            "variable: hello",
            "working directory: /",
            "input: first",
            "input: second",
        ]
    );
}

#[test]
fn a_process_ends_with_the_code_it_exits_with() {
    let output = run("piped");
    assert!(output.has("ended: exited 3"), "{:#?}", output.lines());
}

#[test]
fn a_process_reaches_a_folder_added_at_the_path_it_was_added_at() {
    let output = run("folder");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"read: granted".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_process_reaches_nothing_its_program_holds_unless_it_was_added() {
    let output = run("unadded");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"read: NotFound".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_process_given_its_programs_grants_reaches_what_they_grant() {
    let output = run("inherited");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"read: granted".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_process_killed_ends_by_the_kill() {
    let output = run("killed");
    assert!(output.has("ended: signaled KILL"), "{:#?}", output.lines());
}

/// Runs `processes` with `scenario` to its end, the command's file granted to it at
/// `/commands/echo-command.wasm`, and a folder holding `note`, which says `granted`, at
/// `/granted`; what it printed.
fn run(scenario: &str) -> Arc<RecordedOutput> {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let program = engine
        .load(
            Path::new(waos_test_programs::PROCESSES),
            &crate::test_shell::code_of(waos_test_programs::PROCESSES),
        )
        .unwrap();
    let granted = TempDir::new().unwrap();
    fs::write(granted.path().join("note"), "granted").unwrap();
    let grants = TestGrants::new();
    grants.set_file_system(FileSystemGrant {
        mounts: vec![
            read_only(
                Path::new(waos_test_programs::ECHO_COMMAND),
                "/commands/echo-command.wasm",
            ),
            read_only(granted.path(), "/granted"),
        ],
    });
    let output = Arc::new(RecordedOutput::default());
    let environment = ProgramEnvironment {
        arguments: vec![scenario.to_owned()],
        grants: Some(grants),
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    let end = within(running.wait());
    assert!(
        matches!(end, ExitStatus::Returned(Ok(()))),
        "{end:?}: {:#?}",
        output.lines()
    );
    output
}

fn read_only(host: &Path, at: &str) -> Mount {
    Mount {
        host: host.to_owned(),
        at: PathBuf::from(at),
        writable: false,
    }
}

/// What the command wrote, each line as the program said it.
fn written_by_the_command(output: &RecordedOutput) -> Vec<String> {
    output
        .lines()
        .iter()
        .filter_map(|line| line.strip_prefix("command: ").map(str::to_owned))
        .collect()
}
