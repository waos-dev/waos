//! What the library asks or says, over values: the dialog shows what it is handed, its buttons
//! tell their callbacks and leave it open, what it is handed next takes its place, and it goes
//! once it is handed nothing.

use waft::testing::find;
use waft::ui::{EmbedderClient as _, View as _};
use waft::{IntoWidget, Listener, SizedBox, Text};
use waft_cupertino::CupertinoAlertDialog;

use super::cupertino::CupertinoAsked;
use super::fluent::FluentAsked;
use super::{Confirm, Said};
use crate::ui::library::words;
use crate::ui::test_pages::{Calls, desktop_tester, in_cupertino, in_fluent, phone_tester};

/// A question to install Triangle.
fn install_question() -> Said {
    Said {
        title: "Install Triangle?".to_owned(),
        message: "Version 1.0.0".to_owned(),
        icon: None,
        dismiss: "Don't install",
        confirm: Some(Confirm {
            label: words::INSTALL,
            destructive: false,
        }),
    }
}

/// A problem, which only tells.
fn problem() -> Said {
    Said {
        title: words::PROBLEM.to_owned(),
        message: "The package could not be read.".to_owned(),
        icon: None,
        dismiss: words::OK,
        confirm: None,
    }
}

fn alert(said: Option<Said>, on_dismiss: Listener, on_confirm: Listener) -> CupertinoAsked {
    CupertinoAsked {
        said,
        on_dismiss,
        on_confirm,
        child: SizedBox::expand().into_widget(),
    }
}

/// On a phone the question is an alert with both answers; a tap on one tells it and leaves the
/// alert, which says what it is handed next in its place and goes once handed nothing.
#[test]
fn an_alert_says_what_it_is_handed_until_it_is_handed_nothing() {
    let mut tester = phone_tester();
    let (dismissed, confirmed) = (Calls::new(), Calls::new());
    let shown = |said| in_cupertino(alert(said, dismissed.listener(), confirmed.listener()));
    tester.pump_widget(shown(Some(install_question())));
    tester.pump_and_settle();
    assert_eq!(find::text("Install Triangle?").evaluate(&tester).len(), 1);
    tester.tap(find::text(words::INSTALL));
    tester.pump_and_settle();
    assert_eq!(confirmed.made().len(), 1);
    assert_eq!(
        find::text("Install Triangle?").evaluate(&tester).len(),
        1,
        "left open"
    );

    tester.pump_widget(shown(Some(problem())));
    tester.pump_and_settle();
    assert_eq!(
        find::text(words::PROBLEM).evaluate(&tester).len(),
        1,
        "in its place"
    );
    tester.tap(find::text(words::OK));
    assert_eq!(dismissed.made().len(), 1);

    tester.pump_widget(shown(None));
    tester.pump_and_settle();
    assert!(
        find::by_type::<CupertinoAlertDialog>()
            .evaluate(&tester)
            .is_empty()
    );
}

/// On a desktop the question is Fluent's dialog: Install tells its callback and Escape the
/// dismissing one, and it goes once handed nothing.
#[test]
fn a_dialog_says_what_it_is_handed_and_escape_dismisses_it() {
    let mut tester = desktop_tester();
    let (dismissed, confirmed) = (Calls::new(), Calls::new());
    let shown = |said| {
        in_fluent(FluentAsked {
            said,
            on_dismiss: dismissed.listener(),
            on_confirm: confirmed.listener(),
            child: SizedBox::expand().into_widget(),
        })
    };
    tester.pump_widget(shown(Some(install_question())));
    tester.pump_and_settle();
    tester.tap(find::text(words::INSTALL));
    tester.pump_and_settle();
    assert_eq!(confirmed.made().len(), 1);
    tester.send_key_event(
        waft_services::PhysicalKeyboardKey::ESCAPE,
        waft_services::LogicalKeyboardKey::ESCAPE,
    );
    tester.pump_and_settle();
    assert_eq!(dismissed.made().len(), 1);

    tester.pump_widget(shown(None));
    tester.pump_and_settle();
    assert!(find::text("Install Triangle?").evaluate(&tester).is_empty());
}

/// The alert stands over what it is shown over, which stays under it, and neither the system's
/// Back nor anything but an answer takes it away: a question is answered.
#[test]
fn back_neither_dismisses_the_alert_nor_leaves_what_is_under_it() {
    let mut tester = phone_tester();
    let (dismissed, confirmed) = (Calls::new(), Calls::new());
    tester.pump_widget(in_cupertino(CupertinoAsked {
        said: Some(install_question()),
        on_dismiss: dismissed.listener(),
        on_confirm: confirmed.listener(),
        child: Text::new("A tab").into_widget(),
    }));
    tester.pump_and_settle();
    let view = tester.view().id();
    assert!(tester.shell().pop_route(view), "Back goes no further");
    tester.pump_and_settle();
    assert_eq!(find::text("Install Triangle?").evaluate(&tester).len(), 1);
    assert_eq!(find::text("A tab").evaluate(&tester).len(), 1, "under it");
    assert!(dismissed.made().is_empty() && confirmed.made().is_empty());
}
