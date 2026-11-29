//! An engine and its shell: handed none, as on a Linux with no desktop, a program's request for a
//! view is unsupported and a part of the shell it asks for is none; handed one, it takes no
//! second.

use std::path::Path;
use std::sync::Arc;

use waos_engine::{Engine, ProgramEnd};

use crate::test_shell::{
    RecordedOutput, TestShell, config, engine_with_shell, printing_to, within,
};

#[test]
fn a_view_asked_for_with_no_shell_is_unsupported() {
    let shell = TestShell::new();
    let engine = Engine::new(config(), shell.device()).unwrap();
    let output = Arc::new(RecordedOutput::default());
    let workers = engine
        .load(
            Path::new(waos_test_programs::WORKERS),
            &waos_test_programs::code_of(waos_test_programs::WORKERS),
        )
        .unwrap();
    let running = engine.run(&workers, printing_to(&output)).unwrap();
    output.wait_for("view: ViewError::Unsupported");
    running.stop();
}

#[test]
fn a_part_of_the_shell_asked_for_with_no_shell_is_none() {
    let shell = TestShell::new();
    let engine = Engine::new(config(), shell.device()).unwrap();
    let output = Arc::new(RecordedOutput::default());
    let file_dialogs = engine
        .load(
            Path::new(waos_test_programs::FILE_DIALOGS),
            &waos_test_programs::code_of(waos_test_programs::FILE_DIALOGS),
        )
        .unwrap();
    let running = engine.run(&file_dialogs, printing_to(&output)).unwrap();
    let end = within(running.ended());
    assert!(matches!(end, ProgramEnd::Returned(Ok(()))), "{end:?}");
    assert!(output.has("file dialogs: none"), "{:#?}", output.lines());
}

#[test]
fn an_engine_with_a_shell_refuses_a_second() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    assert!(engine.set_shell(shell.shell()).is_err());
}
