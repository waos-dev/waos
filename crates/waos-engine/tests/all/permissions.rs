//! `examples/permissions` under the test shell, with the tests' grants, which the test changes as
//! the permission manager would: the program reads where each permission stands, waits for the
//! answer to its question about notifications, opens its network page and reads the switch turned
//! off there once the user leaves it, and hears each change of what holds. Where the system keeps
//! a permission of its own for the program's notifications and denies it, the system is asked only
//! once the grants allow them, and asking reads denied, as the program's stream of changes hears.
//! With no grants, nothing is granted and nothing waits.

use std::path::Path;
use std::sync::Arc;

use waos_capabilities::{DomainRule, NetworkGrant};
use waos_engine::{Answer, ProgramEnd, ProgramEnvironment, ProgramGrants, Question, Switch};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{
    Asked, RecordedOutput, TestGrants, TestShell, config, printing_to, within,
};

/// What the program prints first: where each permission stands, as the test sets it.
const FIRST_STATES: [&str; 7] = [
    "network: granted",
    "local-network: denied",
    "clipboard-read: granted",
    "clipboard-write: granted",
    "notifications: not asked",
    "camera: not asked",
    "microphone: not asked",
];

#[test]
fn a_program_reads_its_permissions_waits_for_its_asks_and_hears_each_change() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let program = engine
        .load(
            Path::new(waos_test_programs::PERMISSIONS),
            &waos_test_programs::code_of(waos_test_programs::PERMISSIONS),
        )
        .unwrap();
    let grants = TestGrants::new();
    grants.set_network(network(true));
    grants.set_clipboard_read(true);
    grants.set_clipboard_write(true);
    let output = Arc::new(RecordedOutput::default());
    let environment = ProgramEnvironment {
        grants: Some(Arc::clone(&grants) as Arc<dyn ProgramGrants>),
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    for state in FIRST_STATES {
        output.wait_for(state);
    }
    assert!(
        !output
            .lines()
            .iter()
            .any(|line| line.starts_with("processes")),
        "no permission for processes: machines are picked"
    );

    grants
        .changes
        .wait_until("the question is asked", || !grants.asked().is_empty());
    assert_eq!(grants.asked()[0], Asked::Question(Question::Notifications));
    assert!(!output.has("notifications asked: granted"), "it waits");
    grants.set_answer(Question::Notifications, Answer::Granted);
    grants.answer_waiting(Some(Answer::Granted));
    output.wait_for("notifications changed: granted");
    output.wait_until("both asks answered", |lines| {
        count(lines, "notifications asked: granted") == 2
    });

    grants.changes.wait_until("the network page opens", || {
        !grants.settings_opened().is_empty()
    });
    assert_eq!(grants.settings_opened(), [Switch::Network]);
    grants.set_network(network(false));
    output.wait_for("network changed: denied");
    assert!(
        !output.has("network after its settings: denied"),
        "not before the user leaves"
    );
    grants.leave_settings();
    output.wait_for("network after its settings: denied");

    grants.set_clipboard_write(false);
    output.wait_for("clipboard-write changed: denied");
    let end = within(running.ended());
    assert!(matches!(end, ProgramEnd::Returned(Ok(()))), "{end:?}");
}

#[test]
fn notifications_the_grants_allow_read_denied_once_the_system_asked_after_denies_them() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    shell.notifications.keep_permissions();
    shell.notifications.refuse(true);
    let program = engine
        .load(
            Path::new(waos_test_programs::PERMISSIONS),
            &waos_test_programs::code_of(waos_test_programs::PERMISSIONS),
        )
        .unwrap();
    let grants = TestGrants::new();
    let output = Arc::new(RecordedOutput::default());
    let environment = ProgramEnvironment {
        grants: Some(Arc::clone(&grants) as Arc<dyn ProgramGrants>),
        ..printing_to(&output)
    };
    let running = engine.run(&program, environment).unwrap();
    output.wait_for("notifications: not asked");
    grants
        .changes
        .wait_until("the question is asked", || !grants.asked().is_empty());
    assert!(
        shell.notifications.asked().is_empty(),
        "the system is not asked before the grants allow them"
    );
    grants.set_answer(Question::Notifications, Answer::Granted);
    grants.answer_waiting(Some(Answer::Granted));
    output.wait_until("both asks answered", |lines| {
        count(lines, "notifications asked: denied") == 2
    });
    output.wait_for("notifications changed: denied");
    assert!(
        !shell.notifications.asked().is_empty(),
        "the system is asked once the grants allow them"
    );
    running.stop();
}

#[test]
fn a_program_given_no_grants_is_granted_nothing_and_waits_for_nothing() {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let program = engine
        .load(
            Path::new(waos_test_programs::PERMISSIONS),
            &waos_test_programs::code_of(waos_test_programs::PERMISSIONS),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let running = engine.run(&program, printing_to(&output)).unwrap();
    for name in [
        "network",
        "local-network",
        "clipboard-read",
        "clipboard-write",
    ] {
        output.wait_for(&format!("{name}: denied"));
    }
    for name in ["notifications", "camera", "microphone"] {
        output.wait_for(&format!("{name}: denied"));
    }
    output.wait_for("notifications asked: denied");
    output.wait_for("network after its settings: denied");
    running.stop();
    within(running.ended());
}

/// How many of `lines` are `line`.
fn count(lines: &[String], line: &str) -> usize {
    lines.iter().filter(|printed| *printed == line).count()
}

/// The network switch, `on` or off, with every domain beneath it.
fn network(on: bool) -> NetworkGrant {
    NetworkGrant {
        on,
        domains: DomainRule::Any,
    }
}
