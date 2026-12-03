//! The app instances' own rules, over a test's engine with no windows: a start of an install
//! older than a change of its app is refused; a change stops the instance of an earlier install,
//! ending `Replaced` for an install and `Stopped` for a removal, and leaves one of a later
//! install; and changes told out of order keep the newest.

use std::path::Path;

use futures::FutureExt as _;
use waos_engine::{ExitStatus, ProcessEnvironment};

use super::*;
use crate::testing::engine::{self, NoWindows};

fn forever() -> ProgramId {
    "dev.example.forever".parse().unwrap()
}

/// The app instances over a test's engine, and Forever's program.
fn instances_and_program() -> (AppInstances, Program) {
    let engine = Arc::new(engine::engine(Arc::new(NoWindows)));
    let instances = AppInstances::new(
        Arc::clone(&engine),
        FreezePolicy::default(),
        tokio::runtime::Handle::current(),
    );
    let program = engine
        .load(
            Path::new(waos_test_programs::FOREVER),
            &crate::testing::installs::compiled_code_of(waos_test_programs::FOREVER),
        )
        .unwrap()
        .named(forever().as_str());
    (instances, program)
}

/// Starts Forever's `program`, of the install numbered `nth`, as a developer opens it.
async fn start(
    instances: &AppInstances,
    program: &Program,
    nth: u64,
) -> Result<Opened, StartError> {
    let configuration = OpenConfiguration::new(OpenedFor::Development);
    let sequence = SequenceNumber::nth(nth);
    (instances.start(&forever(), program, sequence, &configuration, nothing)).await
}

/// What a start runs with in a test: nothing of WaOS's.
fn nothing() -> anyhow::Result<ProcessEnvironment> {
    Ok(ProcessEnvironment::default())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_of_an_install_older_than_a_change_is_outdated() {
    let (instances, program) = instances_and_program();
    instances
        .stop_for_change(&forever(), PackageChange::Replaced(SequenceNumber::nth(2)))
        .await;

    let older = start(&instances, &program, 1).await.err();

    assert!(matches!(older, Some(StartError::Outdated)), "{older:?}");
    assert!(instances.instance(&forever()).is_none(), "nothing runs");
    let newest = start(&instances, &program, 2).await;
    assert!(
        matches!(newest, Ok(Opened::Started { .. })),
        "the newest starts"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_stops_the_instance_of_an_earlier_install_and_leaves_a_later_one() {
    let (instances, program) = instances_and_program();
    let opened = start(&instances, &program, 2).await.unwrap();

    instances
        .stop_for_change(&forever(), PackageChange::Replaced(SequenceNumber::nth(1)))
        .await;
    assert!(
        instances.instance(&forever()).is_some(),
        "an earlier change, told late, leaves it"
    );
    instances
        .stop_for_change(&forever(), PackageChange::Replaced(SequenceNumber::nth(3)))
        .await;

    assert!(matches!(
        opened.instance().wait().now_or_never(),
        Some(ExitStatus::Stopped)
    ));
    assert!(instances.instance(&forever()).is_none(), "out of the list");
    let outdated = start(&instances, &program, 2).await.err();
    assert!(
        matches!(outdated, Some(StartError::Outdated)),
        "{outdated:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_stops_the_app_and_refuses_every_start_of_what_was_installed() {
    let (instances, program) = instances_and_program();
    start(&instances, &program, 0).await.unwrap();
    let output = instances.output(&forever()).expect("its output").attach();

    instances
        .stop_for_change(&forever(), PackageChange::Removed(SequenceNumber::nth(1)))
        .await;

    let mut last = None;
    while let Some(event) = output.next().await {
        last = Some(event);
    }
    assert_eq!(
        last,
        Some(waos_dev_protocol::RunEvent::Ended(
            waos_dev_protocol::RunEnd::Stopped
        )),
        "it ends stopped, not replaced"
    );
    let again = start(&instances, &program, 0).await.err();
    assert!(matches!(again, Some(StartError::Outdated)), "{again:?}");
}
