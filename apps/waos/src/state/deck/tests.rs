//! The deck's tabs with real apps in them, on an iPhone's shell of the tests' own
//! (`state::test_shell`), which draws nothing unless a test reads what shows (`test_phone`).
//!
//! A program opened from the home gets the home's tab, whose screen its first request takes,
//! measured as the tab's page, which shows it starting until its first picture
//! (`logic::tab_stages`); each view it asks for after is a tab of its
//! own, closed as a window is, its last tab's closing stopping it; a tab keeps the last picture of
//! a program that ended and says how it ended until it is closed; only the page in sight is on
//! screen, the home's taking a program's out of sight; and a program opened again while it starts
//! keeps running in its tab. A running
//! program's icon offers Close, which closes its tab. What fingers do to the deck is `ui::deck`'s
//! tests', and the alert over it the library's dialog's.
//!
//! What a frame lays out or shows (the view measured as the page, no canvas before its first
//! picture, the bars and the labels) is read end to end on a phone that draws (`TestPhone`),
//! whose apps draw no picture; the rest draws nothing.

use waft::ui::{SystemBarsBehavior as WaftSystemBarsBehavior, View};
use waft_test::BarsShown;
use waos_engine::ExitStatus;
use waos_engine::bindings::wasdk::platform::views::SystemBarsBehavior;
use waos_package::ProgramId;
use waos_program_window::ProgramCanvas;

use super::test_phone::{
    TRAP, TRIANGLE, TWO_WINDOWS, app_view, app_views, close, close_tab, current_tab, end,
    has_its_view, iphone, open, stage, start_opening, tab_kinds, with_triangle_running,
};
use crate::logic::tab_page::page_metrics;
use crate::state::test_shell::TestShell;
use crate::ui::library::icon_actions::{IconAction, actions_offered};

/// The program's first view takes the tab's screen, measured as the page; until it has drawn its
/// first picture the page shows the program starting, not its canvas, which would show nothing.
#[test]
fn a_program_opened_gets_its_tabs_view_measured_as_the_page_and_shows_starting_until_it_draws() {
    let phone = with_triangle_running();
    assert_eq!(stage(&phone.shell, TRIANGLE), Some("draw pending"));
    assert_eq!(
        tab_kinds(&phone.shell),
        [TRIANGLE],
        "the home's tab is its own"
    );
    let view = app_view(&phone.shell, TRIANGLE);
    let screen = phone.shell.platform.phone_screen.as_deref().unwrap();
    let page = page_metrics(&screen.metrics());
    let metrics = view.metrics();
    assert_eq!(
        [metrics.width as f64, metrics.height as f64],
        page.physical_size,
        "the page above the bar"
    );
    assert_eq!(
        view.request_id(),
        1,
        "its first request took the tab's screen"
    );
    assert!(
        view.presence().on_screen && view.in_sight(),
        "{:?}",
        view.presence()
    );
    assert!(
        !phone.has::<ProgramCanvas>(),
        "no canvas before the first picture"
    );
    assert!(
        phone.shows("Triangle"),
        "the bar names it: {:?}",
        phone.labels()
    );
}

#[test]
fn each_view_an_app_asks_for_is_a_tab_closed_as_a_window_is() {
    let mut phone = iphone(&[(waos_test_programs::TWO_WINDOWS, TWO_WINDOWS, "Two windows")]);
    open(&mut phone, TWO_WINDOWS);
    phone.run_until("its second view in a tab of its own", |phone| {
        tab_kinds(phone) == [TWO_WINDOWS, TWO_WINDOWS] && app_views(phone, TWO_WINDOWS).len() == 2
    });
    assert_eq!(current_tab(&phone), TWO_WINDOWS);

    close_tab(&mut phone, 0);
    phone.run_until("its first view taken away", |phone| {
        app_views(phone, TWO_WINDOWS).len() == 1
    });
    assert!(phone.runs(TWO_WINDOWS), "it runs on in its other tab");
    assert_eq!(tab_kinds(&phone), [TWO_WINDOWS]);

    close_tab(&mut phone, 0);
    phone.run_until("it is stopped with its last tab", |phone| {
        !phone.runs(TWO_WINDOWS)
    });
    assert_eq!(tab_kinds(&phone), ["home"]);
}

/// A tab keeps how its program ended, which its page says (`ui::deck::pages`), until it is
/// closed; the last tab closed leaves the home.
#[test]
fn a_tab_keeps_how_its_program_ended_until_it_is_closed() {
    let mut phone = iphone(&[(waos_test_programs::TRAP, TRAP, "Trap")]);
    start_opening(&mut phone, TRAP);
    phone.run_until("trap ends", |phone| end(phone, TRAP).is_some());
    assert!(
        matches!(end(&phone, TRAP), Some(ExitStatus::Failed(_))),
        "{:?}",
        end(&phone, TRAP)
    );
    assert_eq!(stage(&phone, TRAP), Some("ended"));
    close(&mut phone, TRAP);
    assert_eq!(stage(&phone, TRAP), None);
    assert_eq!(tab_kinds(&phone), ["home"]);
}

/// Only the tab in sight has its view on screen: the deck arriving at the home, as it tells the
/// tabs once it rests there, takes a program's out of sight, and the program's tab shown again
/// brings it back. What is in sight while the deck moves is `logic::tab_list`'s.
#[test]
fn only_the_tab_in_sight_has_its_view_on_screen() {
    let mut phone = iphone(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")]);
    open(&mut phone, TRIANGLE);
    let view = app_view(&phone, TRIANGLE);
    let tabs = phone.tabs();
    phone.update(&tabs, |tabs, cx| {
        tabs.go_home(cx);
        tabs.arrived(cx);
    });
    assert_eq!(tab_kinds(&phone), [TRIANGLE, "home"]);
    assert!(!view.presence().on_screen, "the home is in sight");
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    phone.update(&tabs, |tabs, cx| {
        let tab = tabs.list().tab_of(&triangle).expect("triangle's tab");
        tabs.show_page(tab, cx);
    });
    assert!(view.presence().on_screen, "back in sight");
}

/// A tab closed while its program was still starting, and the program opened again at once: the
/// second opening finds the first's program running and starts none, and stops none either.
#[test]
fn an_app_opened_again_while_it_starts_keeps_running_in_its_tab() {
    let mut phone = iphone(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")]);
    start_opening(&mut phone, TRIANGLE);
    close(&mut phone, TRIANGLE);
    start_opening(&mut phone, TRIANGLE);
    phone.run_until("triangle's view in its tab", |phone| {
        has_its_view(phone, TRIANGLE)
    });
    phone.run_until("the library's work", |phone| {
        phone.read_library(|library| library.is_idle())
    });
    assert!(
        has_its_view(&phone, TRIANGLE),
        "{:?}",
        stage(&phone, TRIANGLE)
    );
}

/// What triangle's icon offers now, as its held icon's sheet shows it.
fn triangle_offered(phone: &TestShell) -> Vec<IconAction> {
    let id: ProgramId = TRIANGLE.parse().unwrap();
    phone.read_library(|library| actions_offered(library, &id))
}

/// A program in a tab hides the phone's bars while its tab is in front: they show again on the
/// home, hide again as the tab comes back, and show once the tab is closed.
#[test]
fn a_tab_in_front_hides_the_bars_its_program_hid() {
    let mut phone = with_triangle_running();
    let program_view = app_view(&phone.shell, TRIANGLE);
    let bars = program_view
        .system_bars()
        .expect("a phone's tab has bars over it");
    bars.hide(SystemBarsBehavior::ShowTransientBarsBySwipe);
    phone.settle();
    assert_eq!(
        phone.bars_shown(),
        [BarsShown::Hidden(
            WaftSystemBarsBehavior::ShowTransientBarsBySwipe
        )]
    );
    phone.show(None);
    phone.show(Some(TRIANGLE));
    phone.close(TRIANGLE);
    assert_eq!(
        phone.bars_shown(),
        [
            BarsShown::Hidden(WaftSystemBarsBehavior::ShowTransientBarsBySwipe),
            BarsShown::Shown,
            BarsShown::Hidden(WaftSystemBarsBehavior::ShowTransientBarsBySwipe),
            BarsShown::Shown,
        ]
    );
}

#[test]
fn a_running_apps_icon_offers_close_which_closes_its_tab() {
    let mut phone = iphone(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")]);
    assert_eq!(
        triangle_offered(&phone),
        [IconAction::Settings, IconAction::Remove],
        "nothing to close while it does not run"
    );
    open(&mut phone, TRIANGLE);
    phone.run_until("the library hears it runs", |phone| {
        triangle_offered(phone).contains(&IconAction::Close)
    });
    assert_eq!(
        triangle_offered(&phone),
        [IconAction::Settings, IconAction::Close, IconAction::Remove]
    );
    let id: ProgramId = TRIANGLE.parse().unwrap();
    let library = phone.library.clone();
    IconAction::Close.carry_out(&library, &id, &mut phone.shell.app());
    phone.turn();
    assert_eq!(stage(&phone, TRIANGLE), None, "its tab is closed");
    phone.run_until("Close is no longer offered", |phone| {
        !triangle_offered(phone).contains(&IconAction::Close)
    });
}
