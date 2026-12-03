//! `examples/environment` under the test shell: a run reads the standard variables every process
//! reads, and the variables whoever ran it gave it, as `waos run --env NAME=VALUE` gives them,
//! beside WaOS's own `TMPDIR`, which wins over a variable of that name.

use std::path::Path;
use std::sync::Arc;

use waos_engine::{ExitStatus, ProcessEnvironment};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{RecordedOutput, TestShell, config, printing_to, within};

#[test]
fn a_process_reads_its_home_its_user_and_where_its_commands_are() {
    let output = variables_read(Vec::new());
    assert_eq!(
        output.lines(),
        ["HOME=/data", "PATH=/bin", "TMPDIR=/tmp", "USER=user"]
    );
}

#[test]
fn a_run_reads_the_variables_it_was_given_and_waos_s_own_tmpdir_wins() {
    let output = variables_read(vec![
        ("RUST_LOG".to_owned(), "debug".to_owned()),
        ("TMPDIR".to_owned(), "/elsewhere".to_owned()),
    ]);
    assert_eq!(
        output.lines(),
        [
            "HOME=/data",
            "PATH=/bin",
            "RUST_LOG=debug",
            "TMPDIR=/tmp",
            "USER=user"
        ],
        "WaOS's own TMPDIR wins over a variable of that name, and nothing else is passed"
    );
}

/// What `examples/environment` says, run with `variables`.
fn variables_read(variables: Vec<(String, String)>) -> Arc<RecordedOutput> {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let program = engine
        .load(
            Path::new(waos_test_programs::ENVIRONMENT),
            &crate::test_shell::code_of(waos_test_programs::ENVIRONMENT),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let environment = ProcessEnvironment {
        variables,
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    assert!(matches!(within(running.wait()), ExitStatus::Exited(0)));
    output
}

#[test]
fn a_runs_arguments_start_with_the_programs_name() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let program = engine
        .load(
            Path::new(waos_test_programs::ARGUMENTS),
            &crate::test_shell::code_of(waos_test_programs::ARGUMENTS),
        )
        .unwrap()
        .named("dev.example.args");
    let output = Arc::new(RecordedOutput::default());
    let environment = ProcessEnvironment {
        arguments: vec!["--port".to_owned(), "8080".to_owned()],
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    assert!(matches!(within(running.wait()), ExitStatus::Exited(0)));
    assert_eq!(
        output.lines(),
        [
            "argument: dev.example.args",
            "argument: --port",
            "argument: 8080"
        ]
    );
}
