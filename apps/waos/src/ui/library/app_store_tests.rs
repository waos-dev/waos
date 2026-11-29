//! The app store over a source the test serves: an app's row opens its page, which says what its
//! source says of it and gets it, in the launcher and on a phone; and on a phone the tab bar shows
//! each place, and a tap takes a token back.

use waos_package::{Category, Index, ListedProgram};

use super::test_steps::{adds_source, in_launcher, on_phone};
use super::words;
use crate::state::library::test_desktop::LibraryDesktop;
use crate::state::library::test_server::Server;

const TRIANGLE: &str = "dev.example.triangle";

/// The picture the source serves beside its index as Triangle's screenshot.
const TRIANGLE_SCREENSHOT: &str = "triangle-1.png";

/// Back, as Fluent's title bars draw it.
const BACK: &str = "\u{f15b}";

/// A listing of `id` named `name` at 1.0.0, whose package nobody serves: a row to show.
fn listed(id: &str, name: &str) -> ListedProgram {
    ListedProgram::new(
        id.parse().unwrap(),
        name,
        "1.0.0".parse().unwrap(),
        format!("{id}-1.0.0.wapk"),
        [0; 32],
    )
}

/// A source named Example Apps, which lists Triangle, whose package it serves, Maps and Notes,
/// and puts Maps forward.
fn says_what_a_store_shows(index: &mut Index) {
    index.name = Some("Example Apps".to_owned());
    index.featured = vec!["dev.example.maps".parse().unwrap()];
    let triangle = &mut index.programs[0];
    triangle.summary = Some("One triangle, drawn well".to_owned());
    triangle.category = Some(Category::GraphicsDesign);
    triangle.publisher = Some("Example".to_owned());
    triangle.released = Some("2026-11-23".parse().unwrap());
    triangle.description = Some("A triangle of one colour.\n\nNothing else.".to_owned());
    triangle.screenshots = vec![TRIANGLE_SCREENSHOT.to_owned()];
    let mut maps = listed("dev.example.maps", "Maps");
    maps.summary = Some("Find your way".to_owned());
    maps.category = Some(Category::Travel);
    index.programs.push(maps);
    index.programs.push(listed("dev.example.notes", "Notes"));
}

/// The launcher on its app store, with the source of [`says_what_a_store_shows`] read.
fn on_the_store() -> (LibraryDesktop, waft::ui::ViewId, Server) {
    on_the_store_of(in_launcher())
}

/// The library of `desktop`, shown in `view`, on its app store, with the source of
/// [`says_what_a_store_shows`] read.
fn on_the_store_of(
    (mut desktop, view): (LibraryDesktop, waft::ui::ViewId),
) -> (LibraryDesktop, waft::ui::ViewId, Server) {
    let server = Server::start();
    let triangle = desktop.package(
        TRIANGLE,
        "Triangle",
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    server.publish_saying(TRIANGLE, &triangle, "1.0.0", says_what_a_store_shows);
    server.serve_beside_index(
        TRIANGLE_SCREENSHOT,
        include_bytes!("../../../assets/program-default.png"),
    );
    adds_source(&mut desktop, &server.source());
    desktop.update(|library, cx| {
        library.show_page(crate::state::library::LibraryPage::AppStore, cx);
    });
    (desktop, view, server)
}

/// Waits for the install a press on Get started: the app installed, and its code ready.
fn the_install_is_done(desktop: &mut LibraryDesktop) {
    desktop.settle_until("the install", |desktop| {
        desktop.read(|library| !library.installed().is_empty())
    });
    desktop.settle_until_operations_end();
}

/// How many labels say `text`.
fn times_shown(desktop: &LibraryDesktop, text: &str) -> usize {
    desktop
        .labels()
        .iter()
        .filter(|label| *label == text)
        .count()
}

#[test]
fn an_apps_row_opens_its_page_which_says_what_its_source_does_and_gets_it() {
    let (mut desktop, view, _server) = on_the_store();
    desktop.tap(view, "Triangle");
    for said in [
        "Triangle",
        "Example",
        "One triangle, drawn well",
        "A triangle of one colour.",
        "Nothing else.",
        words::VERSION,
        "1.0.0",
        words::RELEASED,
        "23 November 2026",
        words::CATEGORY,
        words::category(Category::GraphicsDesign),
        words::SOURCE,
        "Example Apps",
    ] {
        assert!(desktop.shows(said), "{said}: {:?}", desktop.labels());
    }
    assert!(!desktop.shows("Maps"), "the page of one app");
    desktop.settle_until("its screenshot", |desktop| {
        desktop.read(|library| {
            let source = &library.sources()[0].source;
            library.picture(source, TRIANGLE_SCREENSHOT).is_some()
        })
    });

    desktop.tap(view, words::GET);
    the_install_is_done(&mut desktop);
    assert_eq!(desktop.read(|library| library.installed().len()), 1);
    assert!(
        desktop.shows(words::OPEN) && !desktop.shows(words::GET),
        "{:?}",
        desktop.labels()
    );

    desktop.tap(view, BACK);
    assert!(
        desktop.shows(words::FEATURED) && desktop.shows("Maps"),
        "back on the store: {:?}",
        desktop.labels()
    );
    desktop.type_text(view, "way");
    assert_eq!(
        times_shown(&desktop, "Maps"),
        1,
        "the field has the keyboard"
    );
}

#[test]
fn on_a_phone_an_apps_row_opens_its_page_which_gets_it_and_goes_back_to_the_store() {
    let (mut phone, view, _server) = on_the_store_of(on_phone());
    phone.tap(view, "Triangle");
    for said in [
        "Triangle",
        "Example",
        "One triangle, drawn well",
        "A triangle of one colour.",
        words::VERSION,
        "1.0.0",
        words::SOURCE,
        "Example Apps",
    ] {
        assert!(phone.shows(said), "{said}: {:?}", phone.labels());
    }
    assert!(!phone.shows("Maps"), "the page of one app");

    phone.tap(view, words::GET);
    the_install_is_done(&mut phone);
    assert!(
        phone.shows(words::OPEN) && !phone.shows(words::GET),
        "{:?}",
        phone.labels()
    );

    phone.tap(view, words::GET_PROGRAMS);
    assert!(
        phone.shows("Maps") && phone.shows(words::FEATURED),
        "back on the store: {:?}",
        phone.labels()
    );
}

#[test]
fn on_a_phone_the_tab_bar_shows_each_place_and_a_tap_takes_a_token_back() {
    let (mut phone, view, server) = on_the_store_of(on_phone());
    assert!(phone.shows(words::FEATURED), "{:?}", phone.labels());

    let chosen = words::category(Category::GraphicsDesign);
    phone.tap(view, chosen);
    assert!(phone.shows("Triangle") && !phone.shows("Maps"));
    assert!(
        phone.shows(chosen) && !phone.shows(words::category(Category::Travel)),
        "the category chosen is a token in the field, the chips gone: {:?}",
        phone.labels()
    );
    phone.tap(view, chosen);
    assert!(
        phone.shows("Notes") && phone.shows(words::category(Category::Travel)),
        "the token tapped, every app again: {:?}",
        phone.labels()
    );

    phone.tap(view, words::SOURCES);
    for said in [
        "Example Apps",
        &words::apps_listed(3),
        &server.source(),
        words::ADD_SOURCE,
    ] {
        assert!(phone.shows(said), "{said}: {:?}", phone.labels());
    }
    phone.tap(view, "Example Apps");
    assert!(
        phone.shows(words::FEATURED) && phone.shows("Example Apps"),
        "its apps on Discover, under its token: {:?}",
        phone.labels()
    );
    phone.tap(view, "Example Apps");
    assert!(phone.shows("Maps") && !phone.shows("Example Apps"));

    phone.tap(view, words::UPDATES);
    assert!(phone.shows(words::UP_TO_DATE), "{:?}", phone.labels());
}
