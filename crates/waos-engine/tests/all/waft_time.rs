//! `examples/waft-time`, a Waft app over `wasdk-adapter-waft`, under the test shell: its local
//! `DateTime`'s hour, zone name and offset from UTC are the user's time zone's, read through the
//! adapter's `time_zone_offset` and `time_zone_name`, and its UTC value is the same instant.
//! It is a debug build of Waft, slow to start, and draws, so it runs where the engine makes
//! hardware buffers, on Apple's systems.

use std::path::Path;
use std::sync::Arc;

use waos_engine::{ProgramEnd, ProgramEnvironment, ProgramOutput};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{RecordedOutput, TestShell, config, within};

#[test]
fn a_local_date_time_reads_the_users_hour_and_zone_name() {
    let shell = TestShell::new();
    shell
        .time_zone
        .send_replace(Some("America/New_York".into()));
    let engine = engine_with_shell(config(), shell.shell(), shell.device_with_fonts()).unwrap();
    let program = engine
        .load(
            Path::new(waos_test_programs::WAFT_TIME),
            &waos_test_programs::code_of(waos_test_programs::WAFT_TIME),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let environment = ProgramEnvironment {
        output: Some(Arc::clone(&output) as Arc<dyn ProgramOutput>),
        ..ProgramEnvironment::default()
    };
    let running = engine.run(&program, environment).unwrap();
    let view = within(shell.headless.view(0))
        .and_then(|shown| shown.view())
        .expect("waft-time asks for its window");

    output.wait_for("local: 0 EST");
    output.wait_for("utc: 5, offset -5 h");

    view.close_requested();
    let end = within(running.ended());
    assert!(matches!(end, ProgramEnd::Returned(Ok(()))), "{end:?}");
}
