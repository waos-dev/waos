//! Where apps open on an iPad and an iPhone, and what WaOS does with a view the platform adds
//! without WaOS asking for it in this run: the deck's own view decides (`View::window()` is `Some`
//! on an iPad, `None` on an iPhone); a duplicate WaOS window closes; a restored app scene reopens
//! its app or closes.

use waos_app::logic::placement::{
    DECK_VIEW_TAG, DeckHost, LaunchContainer, PlacementPolicy, RestoredWindow, ViewArrival,
    WindowRestoration,
};

fn first_window_of(app_id: &str) -> WindowRestoration {
    WindowRestoration::parse(&WindowRestoration::encode(app_id, true)).expect("a first window")
}

fn extra_window_of(app_id: &str) -> WindowRestoration {
    WindowRestoration::parse(&WindowRestoration::encode(app_id, false)).expect("an extra window")
}

#[test]
fn on_an_ipad_apps_open_in_windows_of_their_own() {
    let mut policy = PlacementPolicy::mobile_multitask();

    policy.follow_deck_window(true);

    assert_eq!(policy.container_for("zed"), LaunchContainer::Window);
}

#[test]
fn on_an_iphone_apps_open_in_tabs() {
    let mut policy = PlacementPolicy::mobile_multitask();

    policy.follow_deck_window(false);

    assert_eq!(policy.container_for("zed"), LaunchContainer::Tab);
}

#[test]
fn an_iphone_keeps_tabs_whatever_the_user_chose() {
    let mut policy = PlacementPolicy::mobile_multitask();
    policy.follow_deck_window(false);

    policy.set_chosen(LaunchContainer::Window);

    assert_eq!(policy.container_for("zed"), LaunchContainer::Tab);
}

#[test]
fn tabs_chosen_on_an_ipad_hold() {
    let mut policy = PlacementPolicy::phone();

    policy.follow_deck_window(true);

    assert_eq!(policy.container_for("zed"), LaunchContainer::Tab);
}

#[test]
fn the_implicit_view_is_the_deck_until_the_deck_is_shown() {
    assert_eq!(
        ViewArrival::classify(None, false, DeckHost::Unbound),
        ViewArrival::Deck
    );
}

#[test]
fn another_view_carrying_nothing_once_the_deck_is_shown_is_unused() {
    assert_eq!(
        ViewArrival::classify(None, false, DeckHost::Bound),
        ViewArrival::UnusedWaosWindow
    );
}

#[test]
fn a_view_carrying_nothing_without_a_deck_is_left_alone() {
    assert_eq!(
        ViewArrival::classify(None, false, DeckHost::Absent),
        ViewArrival::Other
    );
}

#[test]
fn the_tagged_deck_view_is_the_deck() {
    assert_eq!(
        ViewArrival::classify(Some(DECK_VIEW_TAG), true, DeckHost::Unbound),
        ViewArrival::Deck
    );
}

#[test]
fn a_view_asked_for_in_this_run_is_requested() {
    let tag = WindowRestoration::encode("zed", true);

    assert_eq!(
        ViewArrival::classify(Some(&tag), true, DeckHost::Bound),
        ViewArrival::Requested
    );
}

#[test]
fn a_scene_carrying_an_apps_tag_is_a_restored_app_window() {
    let tag = WindowRestoration::encode("zed", true);

    assert_eq!(
        ViewArrival::classify(Some(&tag), false, DeckHost::Bound),
        ViewArrival::RestoredApp(first_window_of("zed"))
    );
}

#[test]
fn a_restored_first_window_reopens_its_app_in_it() {
    let policy = PlacementPolicy::mobile_multitask();

    assert_eq!(
        policy.restored_window(&first_window_of("zed"), false),
        RestoredWindow::Reopen
    );
}

#[test]
fn a_restored_first_window_closes_where_apps_open_in_tabs() {
    let mut policy = PlacementPolicy::mobile_multitask();
    policy.follow_deck_window(false);

    assert_eq!(
        policy.restored_window(&first_window_of("zed"), false),
        RestoredWindow::CloseAndOpen
    );
}

#[test]
fn a_restored_first_window_closes_where_its_app_runs_already() {
    let policy = PlacementPolicy::mobile_multitask();

    assert_eq!(
        policy.restored_window(&first_window_of("zed"), true),
        RestoredWindow::CloseAndOpen
    );
}

#[test]
fn a_restored_extra_window_closes() {
    let policy = PlacementPolicy::mobile_multitask();

    assert_eq!(
        policy.restored_window(&extra_window_of("zed"), false),
        RestoredWindow::Close
    );
}
