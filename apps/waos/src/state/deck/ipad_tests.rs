//! Apps as an iPad's window scenes, on an iPad's shell of the tests' own that makes a window for
//! each request (`test_phone::ipad`), as Waft's iOS host does where WaOS has more than one window:
//! an app opened from the library asks for its window and takes no tab, until the user shows apps
//! inside WaOS, after which an app opened takes a tab; a first window iPadOS restores at launch
//! starts its app again in it, as Android's Recents does; another window of WaOS's own the user
//! opens closes, the deck staying in its first, whose window comes forward. An iPhone, which makes
//! no window on request, opens every app in a tab and offers no choice.

use super::test_phone::{
    TRIANGLE, app_views, first_window_of, ipad, iphone, open, open_in_a_window, tab_kinds,
};
use crate::logic::window_manager::LaunchContainer;
use crate::state::test_shell::TestShell;

fn with_triangle_installed() -> TestShell {
    ipad(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")])
}

#[test]
fn on_an_ipad_an_app_opened_gets_a_window_of_its_own_and_no_tab() {
    let mut ipad = with_triangle_installed();

    open_in_a_window(&mut ipad, TRIANGLE);

    assert_eq!(ipad.windows_of(TRIANGLE).len(), 1);
    assert_eq!(tab_kinds(&ipad), ["home"], "no tab of the app's");
}

#[test]
fn on_an_ipad_with_apps_shown_inside_waos_an_app_opened_takes_a_tab() {
    let mut ipad = with_triangle_installed();
    let chosen = |ipad: &TestShell| ipad.read_library(|library, app| library.chosen_container(app));
    assert_eq!(
        chosen(&ipad),
        Some(LaunchContainer::Window),
        "windows by default"
    );
    ipad.update_library(|library, cx| library.choose_container(LaunchContainer::Tab, cx));

    open(&mut ipad, TRIANGLE);

    assert_eq!(tab_kinds(&ipad), [TRIANGLE]);
    assert!(ipad.windows_of(TRIANGLE).is_empty(), "no window asked for");
}

#[test]
fn on_an_ipad_a_first_window_restored_at_launch_starts_its_app_again_in_it() {
    let mut ipad = with_triangle_installed();

    let restored = ipad.restore_window(&first_window_of(TRIANGLE));

    ipad.run_until("its view is the window brought back", |ipad| {
        ipad.runs(TRIANGLE) && !app_views(ipad, TRIANGLE).is_empty()
    });
    assert_eq!(app_views(&ipad, TRIANGLE)[0].request_id(), 1);
    assert!(ipad.windows_of(TRIANGLE).is_empty(), "it asked for none");
    assert_eq!(restored.closes(), 0);
}

#[test]
fn on_an_ipad_another_window_of_waos_the_user_opens_closes_and_waos_comes_forward() {
    let mut ipad = with_triangle_installed();
    let before = ipad.waos_window().activations();

    let another = ipad.open_another_waos_window();

    assert_eq!(
        another.closes(),
        1,
        "WaOS shows its one deck in its first window"
    );
    assert_eq!(
        ipad.waos_window().activations(),
        before + 1,
        "WaOS's own window came forward"
    );
}

#[test]
fn an_iphone_offers_no_choice_and_opens_apps_in_tabs() {
    let mut phone = iphone(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")]);
    assert_eq!(
        phone.read_library(|library, app| library.chosen_container(app)),
        None
    );

    open(&mut phone, TRIANGLE);

    assert_eq!(tab_kinds(&phone), [TRIANGLE]);
}
