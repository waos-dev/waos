//! `examples/machines` under the test shell, given this computer as a machine whose commands run
//! in a login environment the test gives, never the user's own shell, with the tests' grants: a
//! machine its user picks is the program's and handed back to its grants to be kept, and the program reads what it runs and its user's login shell, as
//! the provider says them, runs `/bin/echo` with pipes and reads what it
//! printed, reads a file in a new folder from the machine's root by its absolute path, through a
//! symlink holding its absolute path and from above `/`, as any program on the machine does, runs
//! `/bin/sh` in a terminal that echoes what is typed and takes a new size, and ends a command with
//! `terminate` and another with `interrupt`, and ends while a command it started with pipes and
//! another in a terminal run, which leaves neither behind; a machine granted before needs no pick; a pick cancelled, or of a machine no provider
//! offers, gives nothing and keeps nothing; a machine its user set as the picker's answer is the
//! pick, kept, with nothing shown, and one set that no provider offers is none, with nothing shown
//! in its place; and a program given no grants and a shell with no
//! picker holds no machine, nor one given no machines at all.

use std::path::Path;
use std::sync::Arc;

use waos_capabilities::{Architecture, Machines, OperatingSystem};
use waos_engine::{AppInstance, Engine, ProgramEnvironment, ProgramGrants};
use waos_local_processes::{LocalMachines, LoginEnvironment, THIS_COMPUTER};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{
    RecordedOutput, TestGrants, TestShell, config, poll_until, printing_to, within,
};

/// What the program says of a machine picked and acted on, in order: the machines granted after
/// the pick are still the grants' alone, which keep it only as the permission manager does.
#[cfg(unix)]
const ACTED_ON: [&str; 13] = [
    "granted after: []",
    "echo: hello",
    "echo ended: exited 0",
    "root read: from the machine",
    "root read through an absolute symlink: from the machine",
    "root read from above /: from the machine",
    "terminal: 42",
    "terminal resized: 30 100",
    "terminal ended: exited 4",
    "signaled: signaled TERM",
    "interrupted: signaled INT",
    "left running: sleep 6011, sleep 6012",
    "done",
];

// `examples/machines` runs Unix's commands, `/bin/echo` and `/bin/sh`; Windows' are tested in
// `waos-local-processes`.
#[cfg(unix)]
#[test]
fn a_machine_picked_is_kept_and_acted_on_with_pipes_a_terminal_signals_and_its_root() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    shell.machine_picker.answer_with(Some(THIS_COMPUTER));
    let grants = TestGrants::new();
    let output = Arc::new(RecordedOutput::default());
    let running = run(&engine, Some(&grants), vec![this_computer()], &output);
    output.wait_for("granted: []");
    output.wait_for("picked: This computer");
    output.wait_for(&what_this_computer_runs());
    output.wait_for(&this_computers_login_shell());
    for line in ACTED_ON {
        output.wait_for(line);
    }
    assert_eq!(
        shell.machine_picker.asked(),
        [(
            "machines".to_owned(),
            vec![waos_engine::MachineChoice {
                id: THIS_COMPUTER.to_owned(),
                name: "This computer".to_owned(),
            }]
        )],
        "the user was shown this computer, once"
    );
    assert_eq!(
        grants.machines_kept(),
        [THIS_COMPUTER],
        "handed back to be kept"
    );
    within(running.ended());
    for left_running in ["sleep 6011", "sleep 6012"] {
        until_gone(left_running);
    }
}

/// Waits until no process of this computer runs `command_line`, as its program's end ends it.
#[cfg(unix)]
fn until_gone(command_line: &str) {
    poll_until(&format!("{command_line} ends with its program"), || {
        let found = std::process::Command::new("pgrep")
            .args(["-f", command_line])
            .output()
            .expect("pgrep runs");
        found.stdout.is_empty()
    });
}

// `examples/machines` runs Unix's commands, `/bin/echo` and `/bin/sh`; Windows' are tested in
// `waos-local-processes`.
#[cfg(unix)]
#[test]
fn a_machine_granted_before_needs_no_pick() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let grants = TestGrants::new();
    grants.set_machines(&[THIS_COMPUTER]);
    let output = Arc::new(RecordedOutput::default());
    let running = run(&engine, Some(&grants), vec![this_computer()], &output);
    output.wait_for("granted: [This computer]");
    output.wait_for("done");
    assert!(shell.machine_picker.asked().is_empty(), "nobody asked");
    within(running.ended());
}

#[test]
fn a_pick_cancelled_or_of_a_machine_not_offered_gives_nothing_and_keeps_nothing() {
    for answer in [None, Some("build.example.com")] {
        let shell = TestShell::new();
        let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
        shell.machine_picker.answer_with(answer);
        let grants = TestGrants::new();
        let output = Arc::new(RecordedOutput::default());
        let running = run(&engine, Some(&grants), vec![this_computer()], &output);
        within(running.ended());
        assert_eq!(
            output.lines(),
            ["granted: []", "picked: none"],
            "{answer:?}"
        );
        assert!(grants.machines_kept().is_empty(), "{answer:?}");
    }
}

#[test]
fn a_machine_set_as_the_pickers_answer_is_picked_and_kept_unasked_and_one_not_offered_is_none() {
    for (set, kept) in [
        (THIS_COMPUTER, vec![THIS_COMPUTER]),
        ("build.example.com", Vec::new()),
    ] {
        let shell = TestShell::new();
        let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
        shell.machine_picker.answer_with(Some(THIS_COMPUTER));
        let grants = answering_the_picker_with(set);
        let output = Arc::new(RecordedOutput::default());
        let running = run(&engine, Some(&grants), vec![this_computer()], &output);
        let picked = if kept.is_empty() {
            "picked: none"
        } else {
            "picked: This computer"
        };
        output.wait_for(picked);
        running.stop();
        within(running.ended());
        assert!(
            shell.machine_picker.asked().is_empty(),
            "nothing shown for {set}"
        );
        assert_eq!(grants.machines_kept(), kept, "{set}");
    }
}

/// What the program says this computer runs, as the provider says it.
fn what_this_computer_runs() -> String {
    let platform = this_computer()
        .machine(THIS_COMPUTER)
        .expect("this computer")
        .platform();
    let os = match platform.os {
        OperatingSystem::Macos => "macos".to_owned(),
        OperatingSystem::Linux => "linux".to_owned(),
        OperatingSystem::Windows => "windows".to_owned(),
        OperatingSystem::Other(name) => name,
    };
    let arch = match platform.arch {
        Architecture::Aarch64 => "aarch64".to_owned(),
        Architecture::X86_64 => "x86-64".to_owned(),
        Architecture::Other(name) => name,
    };
    format!("platform: {os} {arch}")
}

/// What the program says this computer's login shell is, as the provider says it.
fn this_computers_login_shell() -> String {
    let shell = this_computer()
        .machine(THIS_COMPUTER)
        .expect("this computer")
        .login_shell();
    format!("login shell: {}", shell.as_deref().unwrap_or("none"))
}

#[test]
fn a_program_given_no_grants_and_a_shell_with_no_picker_holds_no_machine() {
    let shell = TestShell::new();
    let mut parts = shell.shell();
    parts.machine_picker = None;
    let engine = engine_with_shell(config(), parts, shell.device()).unwrap();
    let output = Arc::new(RecordedOutput::default());
    let running = run(&engine, None, vec![this_computer()], &output);
    within(running.ended());
    assert_eq!(output.lines(), ["granted: []", "picked: none"]);
}

#[test]
fn a_program_given_no_machines_has_none() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    shell.machine_picker.answer_with(Some(THIS_COMPUTER));
    let output = Arc::new(RecordedOutput::default());
    let grants = TestGrants::new();
    let running = run(&engine, Some(&grants), Vec::new(), &output);
    within(running.ended());
    assert_eq!(output.lines(), ["machines: none"]);
    assert!(shell.machine_picker.asked().is_empty());
}

#[test]
fn a_waiting_machine_picker_is_answered_by_setting_its_row_and_drops_its_prompt() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    shell.machine_picker.hold_picks();
    let grants = TestGrants::new();
    let output = Arc::new(RecordedOutput::default());
    let running = run(&engine, Some(&grants), vec![this_computer()], &output);

    shell.changes.wait_until("machine picker is waiting", || {
        !shell.machine_picker.asked().is_empty()
    });
    assert!(!shell.machine_picker.held_cancelled(0));

    grants.set_machine_answer(THIS_COMPUTER);
    shell
        .changes
        .wait_until("machine picker future is dropped", || {
            shell.machine_picker.held_cancelled(0)
        });
    output.wait_for("picked: This computer");
    running.stop();
    within(running.ended());
}

/// This computer's machines, its commands run with `PATH` and `HOME` alone.
fn this_computer() -> Arc<dyn Machines> {
    let home = std::env::temp_dir();
    Arc::new(LocalMachines::new(LoginEnvironment::given(vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), home.into_os_string()),
    ])))
}

/// Runs `examples/machines` with `grants`, where it has any, and `machines`, its output into
/// `output`.
fn run(
    engine: &Engine,
    grants: Option<&Arc<TestGrants>>,
    machines: Vec<Arc<dyn Machines>>,
    output: &Arc<RecordedOutput>,
) -> AppInstance {
    let environment = ProgramEnvironment {
        grants: grants.map(|grants| Arc::clone(grants) as Arc<dyn ProgramGrants>),
        machines,
        ..printing_to(output)
    };
    let program = engine
        .load(
            Path::new(waos_test_programs::MACHINES),
            &waos_test_programs::code_of(waos_test_programs::MACHINES),
        )
        .unwrap();
    engine.run(&program, environment).unwrap()
}

/// The tests' grants whose picker of machines answers `id`, unasked.
fn answering_the_picker_with(id: &str) -> Arc<TestGrants> {
    let grants = TestGrants::new();
    grants.set_machine_answer(id);
    grants
}
