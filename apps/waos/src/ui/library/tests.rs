//! The library in a window of a phone's size, on a desktop of the tests' own
//! (`state::library::test_desktop`): it takes Cupertino's layout, its home saying nothing is
//! installed with a button to get programs; a page slides in over the home and out again, or goes
//! back with a swipe from the left edge; the apps used often stand in a row over the others; a long
//! name spans its tile; a package picked from a file in Fluent's layout is asked about; a window
//! made as wide as a tablet's takes Fluent's; and a library gone lets go of WaOS.

use std::rc::Rc;
use std::sync::Arc;

use waft::ui::{EmbedderClient as _, OpenOptions, View as _, ViewId};
use waft::{IntoWidget, Offset};
use waft_cupertino::{CupertinoAlertDialog, CupertinoNavigationBar};
use waft_test::{AskedDialog, TestWindow};

use super::app_store::fluent::FluentAppStore;
use super::home::cupertino::CupertinoHome;
use super::home::fluent::FluentHome;
use super::home::icon_grid::SectionLine;
use super::program_icon::ProgramIcon;
use super::test_steps::{installs, started_yesterday};
use super::{LaidOutLibrary, words};
use crate::logic::opened_package::package_file_type;
use crate::state::library::LibraryPage;
use crate::state::library::test_desktop::LibraryDesktop;
use crate::state::phone_window::{PHONE_SCREEN, in_phone_window};

const TRIANGLE: &str = "dev.example.triangle";

/// The desktop with the library in a window of a phone's size, as WaOS starts it for
/// `waos phone`.
fn desktop() -> LibraryDesktop {
    let (desktop, ()) = LibraryDesktop::new(|app, library, recordings, _view_windows| {
        let page = LaidOutLibrary {
            library: library.clone(),
            recordings: recordings.clone(),
            questions_here: true,
        };
        (Some(in_phone_window(app, page.into_widget())), ())
    });
    desktop
}

fn phone_window(desktop: &LibraryDesktop) -> Rc<TestWindow> {
    let windows = desktop.windows();
    assert_eq!(windows.len(), 1, "the phone's window alone");
    Rc::clone(&windows[0])
}

fn phone_view(desktop: &LibraryDesktop) -> ViewId {
    phone_window(desktop).test_view().id()
}

#[test]
fn a_window_of_a_phones_size_takes_cupertinos_layout_and_says_nothing_is_installed() {
    let desktop = desktop();
    assert_eq!(phone_window(&desktop).config().size, PHONE_SCREEN);
    assert!(desktop.has::<CupertinoHome>(), "{:?}", desktop.labels());
    assert!(!desktop.has::<FluentHome>());
    assert!(desktop.shows(words::HOME_TITLE));
    assert!(desktop.shows(words::NO_PROGRAMS) && desktop.shows(words::GET_PROGRAMS));
}

#[test]
fn the_empty_homes_button_gets_programs() {
    let mut desktop = desktop();
    let view = phone_view(&desktop);
    desktop.tap(view, words::GET_PROGRAMS);
    assert!(desktop.shows(words::DISCOVER), "{:?}", desktop.labels());
    assert!(desktop.shows(words::NO_APPS_LISTED));
    desktop.tap(view, words::HOME_TITLE);
    assert!(desktop.shows(words::NO_PROGRAMS), "back on the home");
}

/// A page opened from the home slides in from the right over it, as iOS pushes a page, and its
/// back button slides it out again, the library home at once.
#[test]
fn a_page_slides_in_over_the_home_and_its_back_button_slides_it_out() {
    let mut desktop = desktop();
    let view = phone_view(&desktop);
    desktop.tap_in_motion(view, words::GET_PROGRAMS);
    desktop.frames(2);
    let sliding = desktop
        .find(words::SEARCH_STORE)
        .expect("the page, on its way in");
    assert!(desktop.shows(words::NO_PROGRAMS), "the home, under it");
    desktop.settle();
    let settled = desktop
        .find(words::SEARCH_STORE)
        .expect("the page, in place");
    assert!(
        sliding.dx() > settled.dx() + 50.0,
        "from the right: at {sliding:?}, then {settled:?}"
    );

    desktop.tap_in_motion(view, words::HOME_TITLE);
    assert_eq!(
        desktop.read(|library| library.page().clone()),
        LibraryPage::Home
    );
    desktop.frames(2);
    let leaving = desktop
        .find(words::SEARCH_STORE)
        .expect("the page, on its way out");
    assert!(
        leaving.dx() > settled.dx() + 50.0,
        "to the right: at {leaving:?}"
    );
    desktop.settle();
    assert!(
        !desktop.shows(words::SEARCH_STORE),
        "{:?}",
        desktop.labels()
    );
    assert!(desktop.shows(words::NO_PROGRAMS), "back on the home");
}

/// A swipe from the screen's left edge takes a page back to the home, as on iOS, and the library
/// with it.
#[test]
fn a_swipe_from_the_left_edge_takes_a_page_back_to_the_home() {
    let mut desktop = desktop();
    let view = phone_view(&desktop);
    desktop.tap(view, words::GET_PROGRAMS);
    let [width, height] = PHONE_SCREEN;
    let middle = height / 2.0;
    desktop.swipe(
        view,
        Offset::new(5.0, middle),
        Offset::new(width * 0.8, middle),
    );
    assert_eq!(
        desktop.read(|library| library.page().clone()),
        LibraryPage::Home
    );
    assert!(
        !desktop.shows(words::SEARCH_STORE),
        "{:?}",
        desktop.labels()
    );
    assert!(desktop.shows(words::NO_PROGRAMS), "back on the home");
}

#[test]
fn a_window_made_as_wide_as_a_tablets_takes_fluents_layout() {
    let mut desktop = desktop();
    phone_window(&desktop)
        .test_view()
        .set_physical_size(waft::ui::Size::new(768.0, 1024.0));
    let view = phone_view(&desktop);
    desktop.shell.view_metrics_changed(view);
    desktop.settle();
    assert!(desktop.has::<FluentHome>(), "{:?}", desktop.labels());
    assert!(!desktop.has::<CupertinoNavigationBar>());
}

/// On a phone the apps used often stand in a row of their own over a hairline, where the apps
/// fill more than a row, as on the desktop.
#[test]
fn on_a_phone_the_apps_used_often_stand_in_a_row_over_the_others() {
    let mut desktop = desktop();
    for name in ["Alpha", "Bravo", "Charlie", "Delta", "Echo"] {
        let id = format!("dev.example.{}", name.to_lowercase());
        installs(
            &mut desktop,
            &id,
            name,
            waos::testing::installs::EMPTY_COMPONENT,
        );
    }
    assert!(!desktop.has::<SectionLine>(), "no row yet, so no line");
    started_yesterday(&mut desktop, "dev.example.echo", 3);
    let echoes: Vec<f64> = desktop
        .every("Echo")
        .iter()
        .map(|label| label.dy())
        .collect();
    assert_eq!(echoes.len(), 2, "in its row and among every app");
    let alpha = desktop.find("Alpha").expect("the first app").dy();
    assert!(
        echoes[0] < alpha && alpha < echoes[1],
        "the row over the others: {echoes:?}, {alpha}"
    );
    assert!(desktop.has::<SectionLine>(), "a line between them");
}

#[test]
fn a_long_name_is_laid_out_across_its_tile() {
    let mut desktop = desktop();
    let name = "Notes with a rather long name of many words";
    let package = desktop.package(
        TRIANGLE,
        name,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    desktop.update(|library, cx| library.open_files(vec![package], cx));
    let view = phone_view(&desktop);
    desktop.tap(view, words::INSTALL);
    desktop.settle_until_operations_end();
    let label = desktop
        .bounds_of::<waft::Text>(&|text| text.data.as_deref() == Some(name))
        .expect("the name");
    let icon = desktop
        .bounds_of::<ProgramIcon>(&|_| true)
        .expect("the icon");
    assert!(
        label.width() > icon.width(),
        "the name spans its tile, cut with an ellipsis, not measured to nothing: {label:?}"
    );
}

/// The page that gets programs, shown.
fn on_the_get_page(desktop: &mut LibraryDesktop) {
    desktop.update(|library, cx| library.show_page(LibraryPage::AppStore, cx));
}

/// The dialog Install from file asks for, on the window of `view`: one file, of WaOS's packages.
fn package_dialog(view: ViewId) -> AskedDialog {
    AskedDialog::OpenFile(
        Some(view),
        OpenOptions {
            types: vec![package_file_type()],
            ..OpenOptions::default()
        },
    )
}

#[test]
fn a_package_picked_from_a_file_in_fluents_layout_is_asked_about() {
    let mut desktop = desktop();
    phone_window(&desktop)
        .test_view()
        .set_physical_size(waft::ui::Size::new(768.0, 1024.0));
    let view = phone_view(&desktop);
    desktop.shell.view_metrics_changed(view);
    let package = desktop.package(
        TRIANGLE,
        "Triangle",
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    let dialogs = desktop.file_dialogs().answering_paths(vec![package]);
    on_the_get_page(&mut desktop);
    assert!(desktop.has::<FluentAppStore>(), "{:?}", desktop.labels());
    desktop.tap(view, words::SOURCES);
    desktop.tap(view, words::INSTALL_FROM_FILE);
    assert_eq!(dialogs.asked(), [package_dialog(view)]);
    assert!(desktop.shows("Install Triangle?"), "{:?}", desktop.labels());
    assert!(!desktop.has::<CupertinoAlertDialog>(), "Fluent's dialog");
}

/// What the library leaves running holds no WaOS: a task of its own that held it would keep every
/// app of a WaOS gone running.
#[test]
fn a_library_gone_lets_go_of_waos() {
    let desktop = desktop();
    let waos = Arc::downgrade(&desktop.waos);
    drop(desktop);
    assert_eq!(waos.strong_count(), 0, "WaOS outlives its library");
}
