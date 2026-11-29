//! A program's roles, read from what its component imports: one that imports `wasdk:inspect`
//! asks its grants for the inspector role at its start, the answer told through its access, and
//! does not start without it, refused or unanswered, told apart as not granted; granted it, it
//! sees the programs the embedder gives and traces one the engine runs. A program importing no
//! role asks for none. The inspector is `examples/inspect`, and the program it traces `examples/forever`.

use std::path::Path;
use std::sync::Arc;

use futures::future::{self, BoxFuture};
use futures::stream::{self, BoxStream};
use futures::{FutureExt, StreamExt};
use waos_capabilities::wit::wasdk::inspect::devices::{Program, ProgramChange, StartError};
use waos_capabilities::{AppFiles, AppHold, InspectedApps};
use waos_engine::{
    Answer, Engine, ProgramEnd, ProgramEnvironment, ProgramGrants, Role, RoleNotGranted, TraceKind,
};

use crate::test_shell::{
    Asked, RecordedOutput, TestGrants, TestShell, config, printing_to, within,
};

/// What the inspector runs with: `grants`.
fn with(grants: &Arc<TestGrants>) -> ProgramEnvironment {
    ProgramEnvironment {
        grants: Some(Arc::clone(grants) as Arc<dyn ProgramGrants>),
        ..ProgramEnvironment::default()
    }
}

/// The role the program's end says it was not granted, where it was refused for one.
fn not_granted(end: &ProgramEnd) -> Option<Role> {
    match end {
        ProgramEnd::Failed(error) => error.downcast_ref::<RoleNotGranted>().map(|not| not.role()),
        _ => None,
    }
}

#[test]
fn a_program_importing_wasdk_inspect_asks_for_its_role_at_its_start_and_is_refused_without_it() {
    for answer in [Some(Answer::Denied), None] {
        let shell = TestShell::new();
        let engine = Engine::new(config(), shell.shell(), shell.platform()).unwrap();
        let inspector = engine
            .load(
                Path::new(waos_test_programs::IMPORTS_INSPECT),
                &waos_test_programs::code_of(waos_test_programs::IMPORTS_INSPECT),
            )
            .unwrap();
        let grants = TestGrants::new();
        let running = engine.run(&inspector, with(&grants)).unwrap();
        grants
            .changes
            .wait_until("the role asked for", || !grants.asked().is_empty());
        assert_eq!(grants.asked(), [Asked::Role(Role::Inspector)]);
        grants.answer_waiting(answer);
        let end = within(running.ended());
        assert_eq!(
            not_granted(&end),
            Some(Role::Inspector),
            "{answer:?}: {end:?}"
        );
    }
}

#[test]
fn the_role_question_is_told_through_the_programs_access() {
    let shell = TestShell::new();
    let engine = Engine::new(config(), shell.shell(), shell.platform()).unwrap();
    let inspector = engine
        .load(
            Path::new(waos_test_programs::IMPORTS_INSPECT),
            &waos_test_programs::code_of(waos_test_programs::IMPORTS_INSPECT),
        )
        .unwrap();
    let grants = TestGrants::new();
    let running = engine.run(&inspector, with(&grants)).unwrap();
    grants
        .changes
        .wait_until("the role asked for", || !grants.asked().is_empty());
    let mut permissions = running
        .trace(TraceKind::Permissions)
        .expect("the access is made before the role is checked");
    grants.answer_waiting(Some(Answer::Denied));
    let event = within(async move { permissions.next().await }).expect("the answer is told");
    let json = serde_json::to_value(event).unwrap();
    assert_eq!(
        json["kind"]["question-answered"],
        serde_json::json!({"question": "role.inspector", "answer": "deny"})
    );
    within(running.ended());
}

#[test]
fn a_program_with_no_grants_holds_no_role() {
    let shell = TestShell::new();
    let engine = Engine::new(config(), shell.shell(), shell.platform()).unwrap();
    let inspector = engine
        .load(
            Path::new(waos_test_programs::IMPORTS_INSPECT),
            &waos_test_programs::code_of(waos_test_programs::IMPORTS_INSPECT),
        )
        .unwrap();
    let running = engine
        .run(&inspector, ProgramEnvironment::default())
        .unwrap();
    let end = within(running.ended());
    assert_eq!(not_granted(&end), Some(Role::Inspector), "{end:?}");
}

#[test]
fn a_program_granted_its_role_sees_the_programs_and_traces_one() {
    let shell = TestShell::new();
    let engine = Engine::new(config(), shell.shell(), shell.platform()).unwrap();
    let forever = engine
        .load(
            Path::new(waos_test_programs::FOREVER),
            &waos_test_programs::code_of(waos_test_programs::FOREVER),
        )
        .unwrap();
    let counted = Arc::new(RecordedOutput::default());
    let counting = engine.run(&forever, printing_to(&counted)).unwrap();
    let inspect = engine
        .load(
            Path::new(waos_test_programs::INSPECT),
            &waos_test_programs::code_of(waos_test_programs::INSPECT),
        )
        .unwrap();
    let grants = TestGrants::new();
    grants.set_role(Role::Inspector, Answer::Granted);
    let output = Arc::new(RecordedOutput::default());
    let environment = ProgramEnvironment {
        grants: Some(grants as Arc<dyn ProgramGrants>),
        inspected: Some(Arc::new(TwoPrograms)),
        ..printing_to(&output)
    };
    let inspecting = engine.run(&inspect, environment).unwrap();
    let end = within(inspecting.ended());
    assert!(matches!(end, ProgramEnd::Returned(Ok(()))), "{end:?}");
    let said = output.lines().join("\n");
    for line in [
        "device Test device this=true",
        "program forever \"Forever\" running=true icon=4 days=0",
        "program inspect \"Inspect\" running=true icon=0 days=0",
        "forever uses 0 now",
        "forever wrote: count ",
    ] {
        assert!(said.contains(line), "{line:?} in {said}");
    }
    counting.stop();
    within(counting.ended());
}

/// What an inspector sees in the tests: forever and the inspector, both running, forever with
/// an icon of four bytes.
struct TwoPrograms;

impl InspectedApps for TwoPrograms {
    fn device_name(&self) -> String {
        "Test device".to_owned()
    }

    fn apps(&self) -> BoxFuture<'static, Vec<Program>> {
        let program = |id: &str, name: &str| Program {
            id: id.to_owned(),
            name: name.to_owned(),
            version: None,
            running: true,
        };
        future::ready(vec![
            program("forever", "Forever"),
            program("inspect", "Inspect"),
        ])
        .boxed()
    }

    fn app_changes(&self) -> BoxStream<'static, ProgramChange> {
        stream::pending().boxed()
    }

    fn icon(&self, id: &str) -> BoxFuture<'static, Option<Vec<u8>>> {
        future::ready((id == "forever").then(|| vec![0x89, b'P', b'N', b'G'])).boxed()
    }

    fn start_held(&self, _id: &str) -> BoxFuture<'static, Result<AppHold, StartError>> {
        future::ready(Err(StartError::Unknown)).boxed()
    }

    fn end(&self, _id: &str) -> BoxFuture<'static, ()> {
        future::ready(()).boxed()
    }

    fn files(&self, _id: &str) -> Option<AppFiles> {
        None
    }
}

#[test]
fn a_program_importing_no_role_is_asked_about_none() {
    let shell = TestShell::new();
    let engine = Engine::new(config(), shell.shell(), shell.platform()).unwrap();
    let incompatible = engine
        .load(
            Path::new(waos_test_programs::INCOMPATIBLE),
            &waos_test_programs::code_of(waos_test_programs::INCOMPATIBLE),
        )
        .unwrap();
    let grants = TestGrants::new();
    let running = engine.run(&incompatible, with(&grants)).unwrap();
    let end = within(running.ended());
    assert_eq!(not_granted(&end), None, "{end:?}");
    assert!(grants.asked().is_empty());
}
