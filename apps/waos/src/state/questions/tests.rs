//! The questions apps put to their user. Their rules, on a desktop of the tests' own for the apps'
//! windows over the one startup kept in memory (`state::test_shell`): an app's questions are
//! asked one at a time, the next once the first is replied to; the question of an app with a
//! window is put over that window, and one of an app with none has a window of its own, closed
//! once it is replied to; and a question whose asker stops waiting goes, its prompt with it. Where
//! WaOS has one window, a phone's, a question shows as a dialog over the deck, read on a phone
//! that draws (`state::deck::test_phone`). The sheet's words and buttons are
//! `ui::question_sheet`'s tests'.

use std::rc::Rc;
use std::sync::Arc;

use futures::FutureExt;
use waos::permissions::{AppInfo, Prompts};
use waos_engine::{Answer, Question};
use waos_package::ProgramId;

use crate::logic::prompts::{Asking, ProgramQuestion, Reply};
use crate::state::deck::test_phone::TestPhone;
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
fn a_question_asked_in_waos_one_window_shows_as_a_dialog_over_the_deck_and_its_answer_reaches_the_app()
 {
    let mut phone = TestPhone::iphone(&[]);
    let mut camera = phone.shell.prompts.ask(&forever(), Question::Camera);
    phone.settle_until("the question is asked", |phone| {
        let app = phone.shell.app();
        phone.questions.read(&app).oldest().is_some()
    });
    assert!(phone.shows("Allow dev.example.forever to use the camera?"));

    phone.tap("Allow");
    phone.settle();

    assert_eq!(camera.as_mut().now_or_never(), Some(Some(Answer::Granted)));
    assert!(!phone.shows("Allow"), "the dialog is gone");
}
