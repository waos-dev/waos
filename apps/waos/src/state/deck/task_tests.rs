//! Apps as Android's tasks, on an Android phone's shell of the tests' own that makes a window for
//! each request (`test_phone::android`): an app opened from the library asks for its windows, each
//! made with the app's name and icon and naming the app and whether it is its first window, and
//! none takes a tab; one opened again while it runs brings its window forward; a first window the
//! system restores starts its app again in it, and an extra one closes; Back at an app's first
//! screen asks the app to close the window, as a desktop's close button does, and goes to an app
//! that handles it; a window swiped away ends its view, and the app with its last; with tabs
//! chosen as the container, which the user's preferences keep, an app opened after takes a tab,
//! as in the deck's own tests; and the container decides where all of an app's windows go, a
//! window brought back closing where tabs are chosen, the app opening in tabs.
//!
//! What reaches an app through its window's widget, which a frame builds (a tap, and Back once the
//! app handles it), is played on a phone that draws (`TestPhone`); the rest draws nothing.

use waft::Offset;
use waft::ui::{HostWindow, View};
use waos::testing::packages::{ICON_PIXEL, ICON_SIDE};
use waos_program_window::{WindowRestoration, WindowRole};

use super::test_phone::{
    BACK, SURVEY, TRIANGLE, TWO_WINDOWS, TestPhone, android, app_views, first_window_of, open,
    open_in_a_window, start_opening, tab_kinds,
};
use crate::logic::preferences::Preferences;
use crate::logic::window_manager::LaunchContainer;
use crate::state::library::CHOSEN_CONTAINER;
use crate::state::test_shell::TestShell;

fn with_triangle_installed() -> TestShell {
    android(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")])
}

#[test]
fn an_app_opened_gets_its_window_with_its_name_its_icon_and_what_names_it() {
    let mut phone = with_triangle_installed();
    open_in_a_window(&mut phone, TRIANGLE);
    let windows = phone.windows_of(TRIANGLE);
    assert_eq!(windows.len(), 1);
    let window = &windows[0];
    assert_eq!(window.config().title, "Triangle");
    let icon = window.config().icon.clone().expect("the package's icon");
    assert_eq!((icon.width, icon.height), (ICON_SIDE, ICON_SIDE));
    assert_eq!(&icon.rgba[..4], ICON_PIXEL);
    assert_eq!(
        window.test_view().initial_data(),
        Some(first_window_of(TRIANGLE))
    );
    let views = app_views(&phone, TRIANGLE);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].request_id(), 1, "its first request took it");
    assert_eq!(tab_kinds(&phone), ["home"], "no tab of its own");
}

#[test]
fn an_app_opened_again_brings_its_window_forward() {
    let mut phone = with_triangle_installed();
    open_in_a_window(&mut phone, TRIANGLE);
    let window = phone.windows_of(TRIANGLE).remove(0);
    let before = window.activations();
    start_opening(&mut phone, TRIANGLE);
    phone.run_until("its window activated", |_| window.activations() > before);
    assert_eq!(window.activations(), before + 1, "once");
    assert_eq!(phone.windows_of(TRIANGLE).len(), 1, "no second window");
}

#[test]
fn a_first_window_brought_back_starts_its_app_in_it() {
    let mut phone = with_triangle_installed();
    let restored = phone.restore_window(&first_window_of(TRIANGLE));
    phone.run_until("its view is the window brought back", |phone| {
        phone.runs(TRIANGLE) && !app_views(phone, TRIANGLE).is_empty()
    });
    let views = app_views(&phone, TRIANGLE);
    assert_eq!(views.len(), 1);
    assert_eq!(
        views[0].request_id(),
        1,
        "its first request took the window brought back"
    );
    assert!(views[0].presence().on_screen);
    assert!(phone.windows_of(TRIANGLE).is_empty(), "it asked for none");
    assert_eq!(restored.title(), "Triangle", "the card names it again");
    assert!(restored.icon().is_some(), "with its icon");
    assert_eq!(restored.closes(), 0);
}

#[test]
fn an_extra_window_brought_back_closes_at_once() {
    let mut phone = with_triangle_installed();
    let extra = WindowRestoration {
        program: TRIANGLE.to_owned(),
        role: WindowRole::Extra,
    };
    let restored = phone.restore_window(&extra.initial_data());
    phone.run_until("the library's work", |phone| {
        phone.read_library(|library, _| library.is_idle())
    });
    assert_eq!(restored.closes(), 1);
    assert!(!phone.runs(TRIANGLE), "nothing started for it");
}

#[test]
fn back_at_an_apps_first_screen_asks_it_to_close_its_window() {
    let mut phone = with_triangle_installed();
    open_in_a_window(&mut phone, TRIANGLE);
    let window = phone.windows_of(TRIANGLE).remove(0);
    assert!(phone.back_in(window.test_view().id()), "WaOS handled it");
    phone.run_until("its app closes the window, as it decides", |_| {
        window.closes() == 1
    });
    assert!(
        !HostWindow::is_minimized(&*window),
        "closed, not sent to the background"
    );
}

#[test]
fn back_in_an_app_that_handles_it_is_the_apps() {
    let mut phone = TestPhone::android(&[(waos_test_programs::BACK, BACK, "Back")]);
    start_opening(&mut phone.shell, BACK);
    phone.settle_until("its window arrives", |phone| {
        phone.runs(BACK) && !app_views(phone, BACK).is_empty()
    });
    let window = phone.shell.windows_of(BACK).remove(0);
    let view = window.test_view().id();
    phone.tap_in(view, Offset::new(100.0, 100.0));
    phone.settle_until("it says it handles Back", |phone| {
        app_views(phone, BACK)[0].handles_back()
    });
    assert!(phone.back_in(view));
    phone.settle_until("it went back to its first page", |phone| {
        !app_views(phone, BACK)[0].handles_back()
    });
    assert_eq!(window.closes(), 0, "the app's own Back");
}

#[test]
fn an_apps_last_window_swiped_away_ends_it() {
    let mut phone = android(&[(waos_test_programs::SURVEY, SURVEY, "Survey")]);
    open_in_a_window(&mut phone, SURVEY);
    phone.run_until_idle(SURVEY);
    let window = phone.windows_of(SURVEY).remove(0);
    phone.swipe_away(&window);
    phone.run_until("survey ends", |phone| !phone.runs(SURVEY));
}

#[test]
fn with_tabs_chosen_an_app_opened_takes_a_tab() {
    let mut phone = with_triangle_installed();
    let chosen =
        |phone: &TestShell| phone.read_library(|library, app| library.chosen_container(app));
    assert_eq!(
        chosen(&phone),
        Some(LaunchContainer::Window),
        "tasks by default"
    );
    phone.update_library(|library, cx| library.choose_container(LaunchContainer::Tab, cx));
    assert_eq!(chosen(&phone), Some(LaunchContainer::Tab));
    let kept = Preferences::open(phone.folder.path().join("preferences.toml"));
    assert_eq!(
        kept.get(&CHOSEN_CONTAINER),
        LaunchContainer::Tab,
        "kept in the preferences"
    );
    open(&mut phone, TRIANGLE);
    assert_eq!(tab_kinds(&phone), [TRIANGLE]);
    assert!(phone.windows_of(TRIANGLE).is_empty(), "no window asked for");
    assert_eq!(app_views(&phone, TRIANGLE)[0].request_id(), 1);
}

fn with_two_windows_installed() -> TestShell {
    android(&[(waos_test_programs::TWO_WINDOWS, TWO_WINDOWS, "Two windows")])
}

fn until_both_windows_arrive(phone: &mut TestShell) {
    phone.run_until("both of its windows arrive", |phone| {
        phone.runs(TWO_WINDOWS) && app_views(phone, TWO_WINDOWS).len() == 2
    });
}

#[test]
fn with_tabs_chosen_a_window_brought_back_closes_and_its_app_opens_in_tabs() {
    let mut phone = with_two_windows_installed();
    phone.update_library(|library, cx| library.choose_container(LaunchContainer::Tab, cx));

    let restored = phone.restore_window(&first_window_of(TWO_WINDOWS));
    until_both_windows_arrive(&mut phone);

    assert_eq!(restored.closes(), 1);
    let tabs = tab_kinds(&phone);
    assert_eq!(
        tabs.iter().filter(|kind| *kind == TWO_WINDOWS).count(),
        2,
        "both in tabs: {tabs:?}"
    );
    assert!(
        phone.windows_of(TWO_WINDOWS).is_empty(),
        "no window asked for"
    );
}

#[test]
fn with_windows_chosen_a_window_brought_back_takes_its_apps_first_and_the_others_are_windows() {
    let mut phone = with_two_windows_installed();

    let restored = phone.restore_window(&first_window_of(TWO_WINDOWS));
    until_both_windows_arrive(&mut phone);

    assert_eq!(restored.closes(), 0);
    assert_eq!(
        phone.windows_of(TWO_WINDOWS).len(),
        1,
        "the other asked for one"
    );
    assert_eq!(tab_kinds(&phone), ["home"], "no tab of the app's");
}
