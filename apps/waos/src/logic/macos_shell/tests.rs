use std::path::Path;

use waos::testing::engine::{self, WITHIN};
use waos_engine::{ExitStatus, ProgramEnvironment};

use super::*;

#[tokio::test]
async fn where_there_can_be_no_apps_a_window_asked_for_fails_and_none_is_shown() {
    let placement = NoWindowProcesses::new("the window library is not there".to_owned());
    let engine = engine::engine(Arc::new(placement));
    let survey = engine
        .load(
            Path::new(waos_test_programs::SURVEY),
            &waos::testing::installs::compiled_code_of(waos_test_programs::SURVEY),
        )
        .expect("survey loads");
    let program = engine
        .run(&survey, ProgramEnvironment::default())
        .expect("survey runs");
    let end = tokio::time::timeout(WITHIN, program.wait())
        .await
        .expect("survey ends once its window is refused");
    assert!(matches!(end, ExitStatus::Returned(Err(()))), "{end:?}");
}
