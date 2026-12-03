//! `examples/processes` under the test shell, starting `examples/echo-command`, installed as the
//! command `echo` at `/bin`, as a process of its own: its input and output, a pipeline, how it
//! ended, a folder added, nothing of the program reached unless added, the program's grants
//! given, a kill, its end with the program, a file outside `/bin` refused, `/dev/null`, and the
//! standard variables under those its parent sets.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use waos_capabilities::{FileSystemGrant, InstalledCommand, InstalledCommands, Mount};
use waos_engine::{Engine, ExitStatus, Process, ProcessEnvironment};

use crate::test_shell::{
    RecordedOutput, TestGrants, TestShell, config, engine_with_shell, printing_to, within,
};

#[test]
fn a_process_reads_the_stream_its_parent_sets_as_its_input_and_its_parent_reads_its_output() {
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
fn a_pipeline_hands_each_process_output_to_the_next_as_its_input() {
    let output = run("pipeline");
    let written = written_by_the_command(&output);
    assert!(
        written.ends_with(&[
            "input: input: first".to_owned(),
            "input: input: second".to_owned()
        ]),
        "{written:#?}"
    );
    assert!(output.has("first ended: exited 0"), "{:#?}", output.lines());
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
fn a_program_stopped_with_a_process_running_is_told_stopped_once_the_process_has_ended() {
    let (_engine, running, output, _granted) = start("running");
    output.wait_for("started");
    running.stop();
    assert!(matches!(within(running.wait()), ExitStatus::Stopped));
    assert_eq!(running.stats().processes(), 0);
}

#[test]
fn a_command_in_bin_runs_its_installed_apps_code_and_its_parent_hears_its_exit_code() {
    let (_engine, running, output, _granted) = start("exit-code");
    let end = within(running.wait());
    assert!(
        matches!(end, ExitStatus::Exited(3)),
        "{end:?}: {:#?}",
        output.lines()
    );
}

#[test]
fn a_file_outside_bin_is_no_command() {
    let output = run("not-in-bin");
    assert!(
        output.has("refused: StartError::NotACommand(\"only a command in /bin starts\")"),
        "{:#?}",
        output.lines()
    );
}

#[test]
fn a_process_killed_ends_by_the_kill() {
    let output = run("killed");
    assert!(output.has("ended: signaled KILL"), "{:#?}", output.lines());
}

#[test]
fn reading_dev_null_gives_the_end_of_the_file_at_once() {
    let output = run("null");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"read: ".to_owned()),
        "nothing read: {written:#?}"
    );
}

#[test]
fn writing_to_dev_null_takes_everything() {
    let output = run("null");
    let written = written_by_the_command(&output);
    assert!(written.contains(&"wrote: done".to_owned()), "{written:#?}");
}

#[test]
fn a_variable_its_parent_sets_wins_over_a_standard_one() {
    let output = run("variables");
    assert_eq!(
        written_by_the_command(&output),
        ["HOME=/work", "PATH=/bin", "USER=user"]
    );
}

/// Runs `processes` with `scenario` to its end; what it printed.
fn run(scenario: &str) -> Arc<RecordedOutput> {
    let (_engine, running, output, _granted) = start(scenario);
    let end = within(running.wait());
    assert!(
        matches!(end, ExitStatus::Exited(0)),
        "{end:?}: {:#?}",
        output.lines()
    );
    output
}

/// Starts `processes` with `scenario`, `echo-command` and `environment` installed as the commands
/// `echo` and `env`, and a
/// folder holding `note`, which says `granted`, granted at `/granted`: the engine, the program,
/// what it prints and the folder, which goes when dropped.
fn start(scenario: &str) -> (Engine, Process, Arc<RecordedOutput>, TempDir) {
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
        mounts: vec![read_only(granted.path(), "/granted")],
    });
    let output = Arc::new(RecordedOutput::default());
    let environment = ProcessEnvironment {
        arguments: vec![scenario.to_owned()],
        grants: Some(grants),
        commands: Some(Arc::new(Commands)),
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    (engine, running, output, granted)
}

/// The commands installed: `echo-command`, as an app that declares `echo`, and `environment`, as
/// one that declares `env`, their code compiled as their installs would.
struct Commands;

impl InstalledCommands for Commands {
    fn changes(&self) -> u64 {
        0
    }

    fn commands(&self) -> Vec<InstalledCommand> {
        vec![
            installed("echo", waos_test_programs::ECHO_COMMAND),
            installed("env", waos_test_programs::ENVIRONMENT),
        ]
    }
}

/// The command `name`, `component`'s code.
fn installed(name: &str, component: &str) -> InstalledCommand {
    InstalledCommand {
        name: name.to_owned(),
        component: PathBuf::from(component),
        code: crate::test_shell::code_of(component),
    }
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
