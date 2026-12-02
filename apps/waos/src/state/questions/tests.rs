//! The questions apps put to their user. Their rules, on a desktop of the tests' own for the apps'
//! windows over the one startup kept in memory (`state::test_shell`): an app's questions are
//! asked one at a time, the next once the first is replied to; the question of an app with a
//! window is put over that window, and one of an app with none has a window of its own, closed
//! once it is replied to; and a question whose asker stops waiting goes, its prompt with it. On a
//! phone, read as it draws (`state::deck::test_phone`), the question of an app in a tab shows over
//! that tab, and one of an app with no view has a tab of its own; on an iPad, the question of an
//! app in its window shows over that window, not in WaOS's. The sheet's words and buttons are
//! `ui::question_sheet`'s tests'.

use std::rc::Rc;
use std::sync::Arc;

use futures::FutureExt;
use waos::permissions::{AppInfo, Prompts};
use waos_engine::{Answer, Question};
use waos_package::ProgramId;

use crate::logic::prompts::{Asking, ProgramQuestion, Reply};
use crate::state::deck::test_phone::{TestPhone, ipad, open_in_a_window, tab_kinds};
use crate::state::test_shell::{Environment, TestShell};
use crate::state::test_system::Lines;

const PERMISSIONS: &str = "dev.example.permissions";
const FOREVER: &str = "dev.example.forever";

/// Forever, an app with no window, as its permissions ask about it.
fn forever() -> AppInfo {
    AppInfo {
        id: FOREVER.to_owned(),
        name: "Forever".to_owned(),
    }
}

/// The permission `app`'s user is asked about now, if a permission is what they are asked.
fn asked_now(desktop: &TestShell, app: &ProgramId) -> Option<Question> {
    let app_state = desktop.shell.app();
    let questions = desktop.questions.read(&app_state);
    match &questions.asked_of(app)?.asking {
        Asking::Question {
            question: ProgramQuestion::Permission(question),
            ..
        } => Some(*question),
        _ => None,
    }
}

/// `app`'s user replies `answer` to the question they are asked now.
fn reply(desktop: &mut TestShell, app: &ProgramId, answer: Answer) {
    let reply = Some(Reply::Answer(answer));
    desktop
        .questions
        .update(&mut desktop.shell.app(), |questions, cx| {
            questions.reply(app, reply, cx);
        });
}

#[test]
fn an_apps_questions_are_asked_one_at_a_time() {
    let mut desktop = TestShell::start(Environment::desktop());
    let id: ProgramId = FOREVER.parse().unwrap();
    let mut camera = desktop.prompts.ask(&forever(), Question::Camera);
    let mut microphone = desktop.prompts.ask(&forever(), Question::Microphone);
    desktop.run_until("the first question asked", |desktop| {
        asked_now(desktop, &id) == Some(Question::Camera)
    });

    reply(&mut desktop, &id, Answer::Granted);

    desktop.run_until("the next question asked", |desktop| {
        asked_now(desktop, &id) == Some(Question::Microphone)
    });
    assert_eq!(camera.as_mut().now_or_never(), Some(Some(Answer::Granted)));
    assert_eq!(microphone.as_mut().now_or_never(), None, "not answered yet");
    assert_eq!(desktop.windows_made(), 1, "in the one prompt");
}

#[test]
fn the_question_of_an_app_with_a_window_is_put_over_that_window() {
    let mut desktop = TestShell::start(Environment::desktop());
    let output = Arc::new(Lines::default());
    let component = waos_test_programs::PERMISSIONS;
    desktop.run_as(component, PERMISSIONS, "Permissions", &output);
    let id: ProgramId = PERMISSIONS.parse().unwrap();
    desktop.run_until("its window, and its question", |desktop| {
        desktop.windows_made() == 1 && asked_now(desktop, &id) == Some(Question::Notifications)
    });
    assert_eq!(desktop.windows_made(), 1, "no window of the question's own");
}

#[test]
fn the_question_of_an_app_with_no_window_has_a_window_of_its_own_closed_once_replied_to() {
    let mut desktop = TestShell::start(Environment::desktop());
    let output = Arc::new(Lines::default());
    desktop.run_as(waos_test_programs::FOREVER, FOREVER, "Forever", &output);
    let id: ProgramId = FOREVER.parse().unwrap();
    let mut answered = desktop.prompts.ask(&forever(), Question::Camera);
    desktop.run_until("the question's window", |desktop| {
        desktop.windows_made() == 1 && asked_now(desktop, &id).is_some()
    });
    let window = Rc::clone(&desktop.platform.windows.made()[0]);
    assert_eq!(window.config().title, "Forever");

    reply(&mut desktop, &id, Answer::Denied);

    desktop.run_until("the question's window closes", |_| window.closes() == 1);
    assert_eq!(answered.as_mut().now_or_never(), Some(Some(Answer::Denied)));
}

#[test]
fn a_question_whose_asker_stops_waiting_goes_with_its_prompt() {
    let mut desktop = TestShell::start(Environment::desktop());
    let output = Arc::new(Lines::default());
    desktop.run_as(waos_test_programs::FOREVER, FOREVER, "Forever", &output);
    let id: ProgramId = FOREVER.parse().unwrap();
    let answered = desktop.prompts.ask(&forever(), Question::Camera);
    desktop.run_until("the question's window", |desktop| {
        desktop.windows_made() == 1 && asked_now(desktop, &id).is_some()
    });
    let window = Rc::clone(&desktop.platform.windows.made()[0]);

    drop(answered);

    desktop.run_until("the question's window closes", |_| window.closes() == 1);
    assert_eq!(asked_now(&desktop, &id), None, "the question went");
}

#[test]
fn on_a_phone_the_question_of_an_app_in_a_tab_shows_over_that_tab() {
    let mut phone =
        TestPhone::iphone(&[(waos_test_programs::PERMISSIONS, PERMISSIONS, "Permissions")]);
    phone.open(PERMISSIONS);
    let id: ProgramId = PERMISSIONS.parse().unwrap();
    phone.settle_until("its question", |phone| {
        asked_now(phone, &id) == Some(Question::Notifications)
    });
    assert!(phone.shows("Allow Permissions to show notifications?"));
    assert_eq!(
        tab_kinds(&phone.shell),
        [PERMISSIONS],
        "no tab of the question's own"
    );
    phone.show(None);
    assert!(
        !phone.shows("Allow Permissions to show notifications?"),
        "not over the home"
    );
    phone.show(Some(PERMISSIONS));

    phone.tap("Allow");
    phone.settle();

    assert_eq!(asked_now(&phone.shell, &id), None, "answered");
    assert!(!phone.shows("Allow"), "the sheet is gone");
}

#[test]
fn on_a_phone_the_question_of_an_app_with_no_view_has_a_tab_of_its_own_closed_once_replied_to() {
    let mut phone = TestPhone::iphone(&[]);
    let mut camera = phone.shell.prompts.ask(&forever(), Question::Camera);
    phone.settle_until("the question's tab", |phone| {
        tab_kinds(phone) == ["the prompt of dev.example.forever"]
    });
    assert!(phone.shows("Allow dev.example.forever to use the camera?"));

    phone.tap("Allow");
    phone.settle();

    assert_eq!(camera.as_mut().now_or_never(), Some(Some(Answer::Granted)));
    assert_eq!(
        tab_kinds(&phone.shell),
        ["home"],
        "the question's tab closed"
    );
}

#[test]
fn on_an_ipad_the_question_of_an_app_in_its_window_shows_over_that_window() {
    let mut ipad = ipad(&[(waos_test_programs::PERMISSIONS, PERMISSIONS, "Permissions")]);
    open_in_a_window(&mut ipad, PERMISSIONS);
    let windows = ipad.windows_made();
    let id: ProgramId = PERMISSIONS.parse().unwrap();

    ipad.run_until("its question", |ipad| {
        asked_now(ipad, &id) == Some(Question::Notifications)
    });

    assert_eq!(
        ipad.windows_made(),
        windows,
        "no window of the question's own"
    );
    assert_eq!(tab_kinds(&ipad), ["home"], "nothing of it in WaOS's deck");
}
