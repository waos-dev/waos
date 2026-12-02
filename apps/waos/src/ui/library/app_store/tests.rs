//! The store over values: Discover shows what the sources put forward over every app, a row
//! offers what it is handed and tells what was pressed, a search, a chip and a token narrow the
//! apps, Updates updates them all, Sources names each source with its apps and its address, and
//! an app's page says what its source says of it and gets it; on a phone, the tab bar asks for
//! each place and follows the place handed.

use std::cell::Cell;
use std::rc::Rc;

use waft::testing::{WidgetTester, find};
use waft::{Center, EditableText, Listener};
use waft_cupertino::CupertinoActivityIndicator;
use waft_services::{LogicalKeyboardKey, PhysicalKeyboardKey};
use waft_winui::ProgressBar;
use waos::sources::Source;
use waos_package::{Category, ListedProgram, ProgramId};

use super::cupertino::CupertinoAppStore;
use super::cupertino_app_page::CupertinoAppPage;
use super::fluent::{FluentAppStore, InstallProgressButton};
use super::fluent_app_page::FluentAppPage;
use super::{AppPage, Discover, RowAction, SourceRow, StoreApp, StoreCallbacks, StorePlaces};
use crate::logic::app_store::{AppStorePlace, CatalogApp};
use crate::logic::offers::Offer;
use crate::state::library::{LibraryPage, PackageOperation};
use crate::ui::library::install_progress::{Progress, ProgressRing};
use crate::ui::library::words;
use crate::ui::test_pages::{
    Calls, desktop_tester, ignored, in_cupertino, in_fluent, phone_tester, tablet_tester,
};

fn id_of(name: &str) -> ProgramId {
    format!("dev.example.{}", name.to_lowercase())
        .parse()
        .expect("an id")
}

fn source() -> Source {
    "https://apps.example/index.json".parse().expect("a source")
}

/// The app `name`, listed at 1.0.0, as a row shows it with `action`.
fn store_app(name: &str, action: RowAction) -> StoreApp {
    let id = id_of(name);
    let listed = ListedProgram::new(
        id.clone(),
        name,
        "1.0.0".parse().expect("a version"),
        format!("{id}-1.0.0.wapk"),
        [0; 32],
    );
    StoreApp {
        app: CatalogApp {
            listed,
            source: source(),
            offer: Offer::Install,
        },
        icon: None,
        line: format!("What {name} does"),
        action,
    }
}

/// An install at `progress`, as a row shows it: Installing…, or Downloading… and how far.
fn installing(progress: Progress) -> RowAction {
    let operation = match progress {
        Progress::Determinate(share) => PackageOperation::Downloading {
            received: (share * 100.0) as u64,
            total: Some(100),
        },
        Progress::Indeterminate => PackageOperation::Installing,
    };
    RowAction::Installing {
        progress,
        status: words::status(Some(operation), None).expect("words for an install"),
    }
}

/// Discover with `apps` listed, `featured` put forward.
fn discovering(featured: &[&str], apps: &[&str]) -> StorePlaces {
    let shown = |names: &[&str]| -> Vec<StoreApp> {
        names
            .iter()
            .map(|name| store_app(name, RowAction::Get))
            .collect()
    };
    StorePlaces {
        discover: Discover {
            featured: shown(featured),
            categories: Vec::new(),
            apps: shown(apps),
        },
        lists_apps: !apps.is_empty(),
        ..StorePlaces::default()
    }
}

/// Callbacks that do nothing, for a test to replace those it looks at.
fn ignoring() -> StoreCallbacks {
    StoreCallbacks {
        on_back: Listener::new(|_| {}),
        on_show_page: ignored(),
        on_place: ignored(),
        on_search: ignored(),
        on_category: ignored(),
        on_source: ignored(),
        on_widen: Listener::new(|_| {}),
        on_install: ignored(),
        on_update_all: Listener::new(|_| {}),
        on_add_source: Rc::new(|_, _| true),
        on_remove_source: ignored(),
        on_install_from_file: None,
    }
}

fn desktop_store(places: StorePlaces, callbacks: StoreCallbacks) -> WidgetTester {
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(FluentAppStore { places, callbacks }));
    tester.pump();
    tester
}

fn shown(tester: &WidgetTester, text: &str) -> usize {
    find::text(text).evaluate(tester).len()
}

/// Discover shows the apps the sources put forward under Featured, over every app under All
/// apps, each with its line; an app put forward is in both.
#[test]
fn discover_shows_what_the_sources_put_forward_over_every_app() {
    let tester = desktop_store(discovering(&["Maps"], &["Maps", "Notes"]), ignoring());
    let top = |text| tester.get_top_left(find::text(text)).dy();
    assert!(top(words::FEATURED) < top(words::ALL_APPS));
    assert_eq!((shown(&tester, "Maps"), shown(&tester, "Notes")), (2, 1));
    assert_eq!(shown(&tester, "What Notes does"), 1);
}

/// While nothing is listed Discover says to add a source; while what is listed is not what was
/// asked for, that none is.
#[test]
fn discover_says_whether_nothing_is_listed_or_nothing_found() {
    let tester = desktop_store(discovering(&[], &[]), ignoring());
    assert_eq!(shown(&tester, words::NO_APPS_LISTED), 1);
    let nothing_found = StorePlaces {
        lists_apps: true,
        ..discovering(&[], &[])
    };
    let tester = desktop_store(nothing_found, ignoring());
    assert_eq!(shown(&tester, words::NO_PROGRAMS_FOUND), 1);
}

/// A row's Get asks to install its app, and its name for the app's page; Installing… and
/// Installed are said in the button's place, and Update is offered beside the line it is handed.
#[test]
fn a_rows_button_installs_its_app_and_its_name_opens_its_page() {
    let (installed, opened) = (Calls::new(), Calls::new());
    let places = StorePlaces {
        discover: Discover {
            apps: vec![
                store_app("Maps", RowAction::Get),
                store_app("Notes", installing(Progress::Indeterminate)),
                store_app("Triangle", RowAction::Installed),
                StoreApp {
                    line: words::update_detail("2.0.0", "1.0.0"),
                    ..store_app("Gallery", RowAction::Update)
                },
            ],
            ..Discover::default()
        },
        lists_apps: true,
        ..StorePlaces::default()
    };
    let mut tester = desktop_store(
        places,
        StoreCallbacks {
            on_install: installed.callback(),
            on_show_page: opened.callback(),
            ..ignoring()
        },
    );
    for said in [words::INSTALLING, words::INSTALLED, words::UPDATE] {
        assert_eq!(shown(&tester, said), 1, "{said}");
    }
    assert_eq!(shown(&tester, &words::update_detail("2.0.0", "1.0.0")), 1);
    tester.tap(find::text(words::GET));
    tester.tap(find::text("Maps"));
    let ids: Vec<ProgramId> = installed
        .made()
        .into_iter()
        .map(|app| app.listed.id)
        .collect();
    assert_eq!(ids, [id_of("Maps")]);
    assert_eq!(opened.made(), [LibraryPage::App(id_of("Maps"))]);
}

/// What is typed in the field is searched for; a chip asks for its category alone; and a
/// category chosen is a token, the chips gone, which Backspace in the empty field takes back.
#[test]
fn the_search_the_chips_and_the_tokens_narrow_the_apps() {
    let (searched, chosen, widened) = (Calls::new(), Calls::new(), Calls::new());
    let callbacks = StoreCallbacks {
        on_search: searched.callback(),
        on_category: chosen.callback(),
        on_widen: widened.listener(),
        ..ignoring()
    };
    let mut places = discovering(&[], &["Maps", "Notes"]);
    places.discover.categories = vec![Category::Productivity, Category::Travel];
    let travel = words::category(Category::Travel);
    let mut tester = desktop_store(places.clone(), callbacks.clone());
    tester.enter_text(find::by_type::<EditableText>(), "way");
    tester.tap(find::text(travel));
    assert_eq!(searched.made(), ["way"]);
    assert_eq!(chosen.made(), [Some(Category::Travel)]);

    let mut tester = desktop_store(
        StorePlaces {
            category: Some(Category::Travel),
            ..places
        },
        callbacks,
    );
    assert_eq!(shown(&tester, travel), 1, "the token, the chips gone");
    assert_eq!(shown(&tester, words::category(Category::Productivity)), 0);
    tester.tap(find::by_type::<EditableText>());
    tester.send_key_down_event(
        PhysicalKeyboardKey::BACKSPACE,
        LogicalKeyboardKey::BACKSPACE,
    );
    assert_eq!(widened.made().len(), 1);
}

/// Discover's search field takes the keyboard as the store comes into sight, so typing searches
/// at once.
#[test]
fn the_search_field_has_the_keyboard_as_discover_shows() {
    let tester = desktop_store(discovering(&[], &["Maps"]), ignoring());
    let field = tester.widget(find::by_type::<EditableText>(), |field: &EditableText| {
        field.focus_node.clone()
    });
    assert!(tester.update(|app| field.has_focus(app)));
}

/// On a tablet, its keyboard on the screen, nothing takes the keyboard as the store opens, as
/// iOS's own App Store leaves its search field until it is tapped.
#[test]
fn on_a_tablet_nothing_has_the_keyboard_as_discover_shows() {
    let mut tester = tablet_tester();
    tester.pump_widget(in_fluent(FluentAppStore {
        places: discovering(&[], &["Maps"]),
        callbacks: ignoring(),
    }));
    tester.pump();
    let field = tester.widget(find::by_type::<EditableText>(), |field: &EditableText| {
        field.focus_node.clone()
    });
    assert!(!tester.update(|app| field.has_focus(app)));
}

/// Updates lists the apps with a newer version under Update all, which updates them all; with
/// none it says every app is up to date.
#[test]
fn updates_lists_the_apps_with_a_newer_version_under_update_all() {
    let updated = Calls::new();
    let places = StorePlaces {
        shown: AppStorePlace::Updates,
        updates: vec![store_app("Maps", RowAction::Update)],
        ..StorePlaces::default()
    };
    let mut tester = desktop_store(
        places.clone(),
        StoreCallbacks {
            on_update_all: updated.listener(),
            ..ignoring()
        },
    );
    tester.tap(find::text(words::UPDATE_ALL));
    assert_eq!(updated.made().len(), 1);
    let tester = desktop_store(
        StorePlaces {
            updates: Vec::new(),
            ..places
        },
        ignoring(),
    );
    assert_eq!(shown(&tester, words::UP_TO_DATE), 1);
}

/// A source's row as Sources shows it.
fn source_row(apps: Result<usize, String>) -> SourceRow {
    SourceRow {
        source: source(),
        logo: None,
        name: "Example Apps".to_owned(),
        address: source().to_string(),
        lists: apps,
    }
}

/// Sources names each source with how many apps it lists and Show apps, which asks for its apps
/// alone; opened, its row says its address with Remove source; with none, it says so.
#[test]
fn sources_names_each_source_and_shows_its_apps_alone_or_removes_it() {
    let (alone, removed) = (Calls::new(), Calls::new());
    let places = StorePlaces {
        shown: AppStorePlace::Sources,
        sources: vec![source_row(Ok(3))],
        ..StorePlaces::default()
    };
    let mut tester = desktop_store(
        places.clone(),
        StoreCallbacks {
            on_source: alone.callback(),
            on_remove_source: removed.callback(),
            ..ignoring()
        },
    );
    assert_eq!(shown(&tester, &words::apps_listed(3)), 1);
    tester.tap(find::text(words::SHOW_APPS));
    assert_eq!(alone.made(), [Some(source())]);
    tester.tap(find::text("Example Apps"));
    tester.pump_and_settle();
    assert_eq!(shown(&tester, &source().to_string()), 1, "its address");
    tester.tap(find::text(words::REMOVE_SOURCE));
    assert_eq!(removed.made(), [source()]);

    let tester = desktop_store(
        StorePlaces {
            sources: Vec::new(),
            ..places
        },
        ignoring(),
    );
    assert_eq!(shown(&tester, words::NO_SOURCES), 1);
}

/// Add asks to add the source typed, and empties the field once it is added, keeping what was
/// typed where it is not.
#[test]
fn add_asks_for_the_source_typed_and_empties_the_field_once_added() {
    let added = Rc::new(Cell::new(false));
    let asked = Calls::new();
    let answer = Rc::clone(&added);
    let record = asked.callback();
    let places = StorePlaces {
        shown: AppStorePlace::Sources,
        ..StorePlaces::default()
    };
    let mut tester = desktop_store(
        places,
        StoreCallbacks {
            on_add_source: Rc::new(move |app, typed| {
                record(app, typed);
                answer.get()
            }),
            ..ignoring()
        },
    );
    let typed = |tester: &WidgetTester| {
        let field = tester.widget(find::by_type::<EditableText>(), |field: &EditableText| {
            field.controller.clone()
        });
        tester.update(|app| field.text_value(app).to_owned())
    };
    tester.enter_text(find::by_type::<EditableText>(), "nowhere");
    tester.tap(find::text(words::ADD));
    assert_eq!(typed(&tester), "nowhere", "kept: not added");
    added.set(true);
    tester.tap(find::text(words::ADD));
    assert_eq!(asked.made(), ["nowhere", "nowhere"]);
    assert_eq!(typed(&tester), "", "added");
}

/// Install from file is offered where the system has a file picker, and asks for it.
#[test]
fn install_from_file_is_offered_where_the_system_has_a_file_picker() {
    let picked = Calls::new();
    let places = StorePlaces {
        shown: AppStorePlace::Sources,
        ..StorePlaces::default()
    };
    let mut tester = desktop_store(
        places.clone(),
        StoreCallbacks {
            on_install_from_file: Some(picked.listener()),
            ..ignoring()
        },
    );
    tester.tap(find::text(words::INSTALL_FROM_FILE));
    assert_eq!(picked.made().len(), 1);
    let tester = desktop_store(places, ignoring());
    assert_eq!(shown(&tester, words::INSTALL_FROM_FILE), 0);
}

/// On a phone the tab bar shows each place and a tap asks for it; the place handed is the tab
/// shown; and a tap on a token takes it back.
#[test]
fn on_a_phone_the_tab_bar_asks_for_each_place_and_a_tap_takes_a_token_back() {
    let (places_asked, chosen) = (Calls::new(), Calls::new());
    let callbacks = StoreCallbacks {
        on_place: places_asked.callback(),
        on_category: chosen.callback(),
        ..ignoring()
    };
    let narrowed = StorePlaces {
        category: Some(Category::Travel),
        ..discovering(&[], &["Maps"])
    };
    let store = |places: StorePlaces| {
        in_cupertino(CupertinoAppStore {
            places,
            callbacks: callbacks.clone(),
        })
    };
    let mut tester = phone_tester();
    tester.pump_widget(store(narrowed.clone()));
    tester.pump_and_settle();
    tester.tap(find::text(words::category(Category::Travel)));
    assert_eq!(chosen.made(), [None]);
    tester.tap(find::text(words::SOURCES));
    assert_eq!(places_asked.made(), [AppStorePlace::Sources]);

    tester.pump_widget(store(StorePlaces {
        shown: AppStorePlace::Sources,
        ..narrowed
    }));
    tester.pump_and_settle();
    assert_eq!(shown(&tester, words::ADD_SOURCE), 1, "on Sources");
}

/// Triangle's page as its source has it.
fn triangle_page(action: RowAction) -> AppPage {
    AppPage {
        app: store_app("Triangle", action),
        summary: Some("One triangle, drawn well".to_owned()),
        publisher: Some("Example".to_owned()),
        screenshots: vec![None],
        description: vec![
            "A triangle of one colour.".to_owned(),
            "Nothing else.".to_owned(),
        ],
        details: vec![
            (words::VERSION, "1.0.0".to_owned()),
            (words::SOURCE, "Example Apps".to_owned()),
        ],
    }
}

/// What an app's page says of it.
const SAID_OF_TRIANGLE: [&str; 8] = [
    "Triangle",
    "Example",
    "One triangle, drawn well",
    "A triangle of one colour.",
    "Nothing else.",
    "1.0.0",
    words::SOURCE,
    "Example Apps",
];

/// An app's page says what its source says of it; Get asks to install it, Open, once it is
/// installed, to open it, and Back to go back.
#[test]
fn an_apps_page_says_what_its_source_does_and_gets_it() {
    let (installed, opened, back) = (Calls::new(), Calls::new(), Calls::new());
    let page = |action| FluentAppPage {
        page: Some(triangle_page(action)),
        on_back: back.listener(),
        on_open: opened.callback(),
        on_install: installed.callback(),
        on_remove: ignored(),
    };
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(page(RowAction::Get)));
    for said in SAID_OF_TRIANGLE {
        assert_eq!(shown(&tester, said), 1, "{said}");
    }
    tester.tap(find::text(words::GET));
    tester.pump_widget(in_fluent(page(RowAction::Installed)));
    tester.tap(find::text(words::OPEN));
    tester.tap(find::by_type::<waft_winui::FontIcon>().first());
    assert_eq!(installed.made().len(), 1);
    assert_eq!(opened.made(), [id_of("Triangle")]);
    assert_eq!(back.made().len(), 1);
}

/// On a phone, the same, its back button named after the store.
#[test]
fn on_a_phone_an_apps_page_says_what_its_source_does_and_gets_it() {
    let (installed, back) = (Calls::new(), Calls::new());
    let mut tester = phone_tester();
    tester.pump_widget(in_cupertino(CupertinoAppPage {
        page: Some(triangle_page(RowAction::Get)),
        on_back: back.listener(),
        on_open: ignored(),
        on_install: installed.callback(),
        on_remove: ignored(),
    }));
    for said in SAID_OF_TRIANGLE {
        assert!(shown(&tester, said) >= 1, "{said}");
    }
    tester.tap(find::text(words::GET));
    tester.tap(find::text(words::GET_PROGRAMS));
    assert_eq!(installed.made().len(), 1);
    assert_eq!(back.made().len(), 1);
}

/// The page of an app no source lists any more says so.
#[test]
fn the_page_of_an_app_no_longer_listed_says_so() {
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(FluentAppPage {
        page: None,
        on_back: Listener::new(|_| {}),
        on_open: ignored(),
        on_install: ignored(),
        on_remove: ignored(),
    }));
    assert_eq!(shown(&tester, words::NO_LONGER_LISTED), 1);
}

/// An installed app's page offers to remove it beside Open and Update, in either layout; one not
/// installed, or installing, offers no removal.
#[test]
fn an_installed_apps_page_offers_to_remove_it() {
    for action in [RowAction::Get, installing(Progress::Indeterminate)] {
        let mut tester = desktop_tester();
        tester.pump_widget(in_fluent(FluentAppPage {
            page: Some(triangle_page(action.clone())),
            on_back: Listener::new(|_| {}),
            on_open: ignored(),
            on_install: ignored(),
            on_remove: ignored(),
        }));
        assert_eq!(shown(&tester, words::ASK_TO_REMOVE), 0, "{action:?}");
    }
    let removed = Calls::new();
    for action in [RowAction::Installed, RowAction::Update] {
        let mut tester = desktop_tester();
        tester.pump_widget(in_fluent(FluentAppPage {
            page: Some(triangle_page(action.clone())),
            on_back: Listener::new(|_| {}),
            on_open: ignored(),
            on_install: ignored(),
            on_remove: removed.callback(),
        }));
        tester.tap(find::text(words::ASK_TO_REMOVE));
        let mut tester = phone_tester();
        tester.pump_widget(in_cupertino(CupertinoAppPage {
            page: Some(triangle_page(action)),
            on_back: Listener::new(|_| {}),
            on_open: ignored(),
            on_install: ignored(),
            on_remove: removed.callback(),
        }));
        tester.tap(find::text(words::REMOVE));
    }
    assert_eq!(removed.made(), vec![id_of("Triangle"); 4]);
}

/// How many of the widgets `T` shown `matches`.
fn shown_where<T: 'static>(tester: &WidgetTester, matches: impl Fn(&T) -> bool + 'static) -> usize {
    find::by_widget_predicate("a widget that matches", move |_app, widget| {
        waft::downcast_widget::<T>(widget).is_some_and(&matches)
    })
    .evaluate(tester)
    .len()
}

/// In Fluent's layout an install's button keeps its width as its words change, from the first
/// percent of the download to installing.
#[test]
fn an_install_s_button_keeps_its_width_as_its_words_change() {
    let width_at = |progress| {
        let RowAction::Installing { progress, status } = installing(progress) else {
            unreachable!("an install's action");
        };
        let mut tester = desktop_tester();
        let button = InstallProgressButton { progress, status };
        tester.pump_widget(in_fluent(Center::new().child(button)));
        tester
            .get_size(find::by_type::<InstallProgressButton>())
            .width()
    };
    let first_percent = width_at(Progress::Determinate(0.01));
    assert_eq!(width_at(Progress::Determinate(0.45)), first_percent);
    assert_eq!(width_at(Progress::Indeterminate), first_percent);
}

/// While an app installs, its button's place shows how far: in Fluent's layout the button fills
/// with the download and says how far, then moves without end while the app installs; in
/// Cupertino's, a ring fills with the download, then spins.
#[test]
fn while_an_app_installs_its_buttons_place_shows_how_far() {
    let downloading = installing(Progress::Determinate(0.45));
    let in_a_row = |action| StorePlaces {
        discover: Discover {
            apps: vec![store_app("Maps", action)],
            ..Discover::default()
        },
        lists_apps: true,
        ..StorePlaces::default()
    };
    let tester = desktop_store(in_a_row(downloading.clone()), ignoring());
    let said = words::status(
        Some(PackageOperation::Downloading {
            received: 45,
            total: Some(100),
        }),
        None,
    );
    assert_eq!(shown(&tester, &said.expect("words for a download")), 1);
    let filled = |bar: &ProgressBar| !bar.is_indeterminate && (bar.value - 45.0).abs() < 1e-9;
    assert_eq!(shown_where(&tester, filled), 1);
    let tester = desktop_store(in_a_row(installing(Progress::Indeterminate)), ignoring());
    assert_eq!(shown(&tester, words::INSTALLING), 1);
    assert_eq!(
        shown_where(&tester, |bar: &ProgressBar| bar.is_indeterminate),
        1
    );

    let page = |action| {
        let mut tester = phone_tester();
        tester.pump_widget(in_cupertino(CupertinoAppPage {
            page: Some(triangle_page(action)),
            on_back: Listener::new(|_| {}),
            on_open: ignored(),
            on_install: ignored(),
            on_remove: ignored(),
        }));
        tester
    };
    let tester = page(downloading);
    let ring = |ring: &ProgressRing| ring.progress == Progress::Determinate(0.45);
    assert_eq!(shown_where(&tester, ring), 1);
    let tester = page(installing(Progress::Indeterminate));
    assert_eq!(
        shown_where(&tester, |_: &CupertinoActivityIndicator| true),
        1
    );
}
