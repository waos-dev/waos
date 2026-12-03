//! `examples/processes` under the test shell, starting `examples/echo-command`, installed as the
//! command `echo` at `/bin`, as a process of its own: its input and output, a pipeline, how it
//! ended, a folder added, nothing of the program reached unless added or inherited, the
//! program's folders, variables, grants and machines each inherited, a folder added at a path
//! taken refused, a kill, its end with the program, a file outside `/bin` refused, `/dev/null`,
//! and the standard variables under those its parent sets. Then `examples/commands`, which starts
//! `echo` with `wasdk::process`, `std::process`'s API: a name found along `PATH`, its output
//! collected, a pipeline, a name not found, its output and input the program's own, its output
//! dropped, and its variables cleared.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use waos_capabilities::{
    FileSystemGrant, InstalledCommand, InstalledCommands, Machines, Mount, ProgramFolders,
};
use waos_engine::{Engine, ExitStatus, Process, ProcessEnvironment};
use waos_local_processes::{LocalMachines, LoginEnvironment, THIS_COMPUTER};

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
fn a_process_given_nothing_of_its_parents_sees_none_of_its_folders_variables_or_machines() {
    let output = run("uninherited");
    let written = written_by_the_command(&output);
    for unreached in ["read: NotFound", "variable: unset", "machines: []"] {
        assert!(written.contains(&unreached.to_owned()), "{written:#?}");
    }
}

#[test]
fn a_process_given_its_parents_folders_reads_its_data_and_shares_its_tmp() {
    let output = run("inherited-folders");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"read: from data".to_owned()),
        "{written:#?}"
    );
    assert!(output.has("shared: written"), "{:#?}", output.lines());
}

#[test]
fn a_folder_added_at_a_path_inherited_refuses_the_start_naming_the_path() {
    let output = run("added-at-inherited");
    assert!(
        output.has("refused: StartError::PathTaken(\"/data\")"),
        "{:#?}",
        output.lines()
    );
}

#[test]
fn two_folders_added_at_one_path_refuse_the_start() {
    let output = run("added-twice");
    assert!(
        output.has("refused: StartError::PathTaken(\"/work\")"),
        "{:#?}",
        output.lines()
    );
}

#[test]
fn a_folder_added_at_bin_refuses_the_start() {
    let output = run("added-at-bin");
    assert!(
        output.has("refused: StartError::PathTaken(\"/bin\")"),
        "{:#?}",
        output.lines()
    );
}

#[test]
fn a_folder_added_at_a_free_path_beside_inherited_folders_is_reached() {
    let output = run("added-beside-inherited");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"read: granted".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_process_given_its_parents_variables_reads_them() {
    let output = run("inherited-variables");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"variable: from the app".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_process_given_its_parents_grants_holds_the_permissions_they_grant() {
    let output = run("inherited-grants");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"clipboard-write: granted".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_process_given_its_parents_machines_holds_them() {
    let output = run("inherited-machines");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"machines: [\"This computer\"]".to_owned()),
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

#[test]
fn a_command_named_without_a_path_is_found_along_path() {
    let output = run_program(waos_test_programs::COMMANDS, "found");
    let written = written_by_the_command(&output);
    assert!(
        written.contains(&"argument: hello".to_owned()),
        "{written:#?}"
    );
}

#[test]
fn a_commands_output_is_collected_with_the_code_it_exits_with() {
    let output = run_program(waos_test_programs::COMMANDS, "output");
    assert!(output.has("code: Some(3)"), "{:#?}", output.lines());
}

#[test]
fn a_commands_output_set_as_the_next_ones_input_makes_a_pipeline() {
    let output = run_program(waos_test_programs::COMMANDS, "pipeline");
    let written = written_by_the_command(&output);
    assert!(
        written.ends_with(&[
            "input: input: first".to_owned(),
            "input: input: second".to_owned()
        ]),
        "{written:#?}"
    );
    assert!(
        output.has("first ended: exit status: 0"),
        "{:#?}",
        output.lines()
    );
}

#[test]
fn a_name_no_command_has_is_not_found() {
    let output = run_program(waos_test_programs::COMMANDS, "unknown");
    assert!(output.has("error: NotFound"), "{:#?}", output.lines());
}

#[test]
fn a_childs_output_inherited_reaches_the_programs_own_beside_what_it_prints() {
    let output = run_program(waos_test_programs::COMMANDS, "inherited-output");
    for line in ["argument: first", "argument: second", "the program's own"] {
        assert!(output.has(line), "{line:?} in {:#?}", output.lines());
    }
}

#[test]
fn waiting_for_a_child_answers_once_its_inherited_output_has_reached_the_programs_own() {
    let output = run_program(waos_test_programs::COMMANDS, "inherited-output");
    let lines = output.lines();
    let at = |line: &str| lines.iter().position(|printed| printed == line);
    assert!(
        at("argument: first") < at("first ended: exit status: 0"),
        "{lines:#?}"
    );
}

#[test]
fn a_childs_output_set_to_null_goes_nowhere_and_never_holds_it() {
    let output = run_program(waos_test_programs::COMMANDS, "null-output");
    assert!(
        output.has("ended: exit status: 0") && !output.has("argument: hello"),
        "{:#?}",
        output.lines()
    );
}

#[test]
fn a_child_given_its_parents_input_reads_what_the_parent_is_given() {
    let output = run_program(waos_test_programs::COMMANDS, "inherited-input");
    let written = written_by_the_command(&output);
    assert!(
        written.ends_with(&[
            "input: first".to_owned(),
            "input: second".to_owned(),
            "echo ended: exit status: 0".to_owned()
        ]),
        "{written:#?}"
    );
}

#[test]
fn a_commands_variables_cleared_leave_only_the_standard_ones_and_those_set_after() {
    let output = run_program(waos_test_programs::COMMANDS, "cleared");
    assert_eq!(
        written_by_the_command(&output),
        ["HOME=/data", "KEPT=set after", "PATH=/bin", "USER=user"]
    );
}

/// Runs `processes` with `scenario` to its end; what it printed.
fn run(scenario: &str) -> Arc<RecordedOutput> {
    run_program(waos_test_programs::PROCESSES, scenario)
}

/// Runs `program` with `scenario` to its end; what it printed.
fn run_program(program: &str, scenario: &str) -> Arc<RecordedOutput> {
    let (_engine, running, output, _granted) = start_program(program, scenario);
    let end = within(running.wait());
    assert!(
        matches!(end, ExitStatus::Exited(0)),
        "{end:?}: {:#?}",
        output.lines()
    );
    output
}

/// Starts `processes` with `scenario`, as [`start_program`].
fn start(scenario: &str) -> (Engine, Process, Arc<RecordedOutput>, TempDir) {
    start_program(waos_test_programs::PROCESSES, scenario)
}

/// Starts `program` with `scenario`, `echo-command`, `environment`, `processes` and `commands`
/// installed as the commands `echo`, `env`, `processes` and `commands`; its own folders, its `/data` holding `note`, which
/// says `from data`; the variable `GREETING`, `from the app`; and granted a folder holding `note`,
/// which says `granted`, at `/granted`, clipboard writes and this computer: the engine, the
/// program, what it prints and its folders, which go when dropped.
fn start_program(program: &str, scenario: &str) -> (Engine, Process, Arc<RecordedOutput>, TempDir) {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let program = engine
        .load(Path::new(program), &crate::test_shell::code_of(program))
        .unwrap();
    let folders = TempDir::new().unwrap();
    let (granted, data) = (folders.path().join("granted"), folders.path().join("data"));
    for folder in [&granted, &data] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(granted.join("note"), "granted").unwrap();
    fs::write(data.join("note"), "from data").unwrap();
    let grants = TestGrants::new();
    grants.set_file_system(FileSystemGrant {
        mounts: vec![read_only(&granted, "/granted")],
    });
    grants.set_clipboard_write(true);
    grants.set_machines(&[THIS_COMPUTER]);
    let output = Arc::new(RecordedOutput::default());
    let environment = ProcessEnvironment {
        arguments: vec![scenario.to_owned()],
        variables: vec![("GREETING".to_owned(), "from the app".to_owned())],
        folders: Some(ProgramFolders {
            data,
            cache: folders.path().join("cache"),
        }),
        grants: Some(grants),
        machines: vec![this_computer()],
        commands: Some(Arc::new(Commands::compiled())),
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    (engine, running, output, folders)
}

/// This computer's machines, its commands run with `PATH` alone.
fn this_computer() -> Arc<dyn Machines> {
    Arc::new(LocalMachines::new(LoginEnvironment::given(vec![(
        "PATH".into(),
        "/usr/bin:/bin".into(),
    )])))
}

/// The commands installed: `echo-command`, as an app that declares `echo`, `environment`, as one
/// that declares `env`, `processes`, as one that declares `processes`, and `commands`, as one
/// that declares `commands`.
struct Commands(Vec<InstalledCommand>);

impl Commands {
    /// The commands, their code compiled as their installs would, before the program runs: a
    /// compile waits its turn behind every other test's, which a test's wait must not count.
    fn compiled() -> Commands {
        Commands(vec![
            installed("echo", waos_test_programs::ECHO_COMMAND),
            installed("env", waos_test_programs::ENVIRONMENT),
            installed("processes", waos_test_programs::PROCESSES),
            installed("commands", waos_test_programs::COMMANDS),
        ])
    }
}

impl InstalledCommands for Commands {
    fn changes(&self) -> u64 {
        0
    }

    fn commands(&self) -> Vec<InstalledCommand> {
        self.0.clone()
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
