//! The launcher's home over values: its empty search field draws no caret and what is typed is
//! searched for; a search handed from elsewhere is put in the field; the arrow keys move a
//! highlight over the icons, which Enter opens, scrolled into sight and gone once the window has
//! the focus again; Backspace takes back the category chosen; and "…" asks for getting apps and
//! the settings, and quits WaOS where it is given the quit. Its window and what summons it are `state::launcher`'s tests'.

use waft::testing::{WidgetTester, find};
use waft::ui::{
    EmbedderClient as _, View as _, ViewFocusDirection, ViewFocusEvent, ViewFocusState,
};
use waft::{CustomScrollView, EditableText};
use waft_services::{LogicalKeyboardKey, PhysicalKeyboardKey};
use waft_winui::{FluentSymbol, FontIcon};
use waos_package::{Category, ProgramId};

use super::home::LauncherHome;
use crate::state::library::{LibraryPage, SettingsPage};
use crate::ui::library::home::fluent::{FluentHomeBody, IconHighlight};
use crate::ui::library::home::{HomeApps, HomeEntry};
use crate::ui::library::icon_actions::IconAction;
use crate::ui::library::words;
use crate::ui::test_pages::{Calls, desktop_tester, ignored, in_fluent};

/// Twenty-six apps, several rows more than the launcher shows without scrolling, named so their
/// order is plain.
const MANY: [&str; 26] = [
    "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliett",
    "Kilo", "Lima", "Mike", "November", "Oscar", "Papa", "Quebec", "Romeo", "Sierra", "Tango",
    "Uniform", "Victor", "Whiskey", "Xray", "Yankee", "Zulu",
];

fn id_of(name: &str) -> ProgramId {
    format!("dev.example.{}", name.to_lowercase())
        .parse()
        .expect("an id")
}

/// The first `count` of [`MANY`] installed, nothing searched.
fn installed(count: usize) -> HomeApps {
    let app = |name: &&str| HomeEntry {
        id: id_of(name),
        name: (*name).to_owned(),
        version: Some("1.0.0".to_owned()),
        icon: None,
        category: None,
        running: false,
        status: None,
        progress: None,
        actions: vec![IconAction::Settings, IconAction::Remove],
    };
    HomeApps {
        installed: MANY[..count].iter().map(app).collect(),
        ..HomeApps::default()
    }
}

/// The launcher's home over `apps`, its callbacks ignored.
fn home(apps: HomeApps) -> LauncherHome {
    LauncherHome {
        body: FluentHomeBody {
            apps,
            recording: None,
            highlighted: None,
            on_open: ignored(),
            on_show_page: ignored(),
            on_category: ignored(),
            on_icon_action: ignored(),
        },
        on_search: ignored(),
        on_quit: None,
    }
}

/// `home` shown, its field given the keyboard.
fn showing(home: LauncherHome) -> WidgetTester {
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(home));
    tester.pump();
    tester
}

/// Whether the search field shows its caret.
fn shows_its_caret(tester: &WidgetTester) -> bool {
    tester.widget(find::by_type::<EditableText>(), |field: &EditableText| {
        field.show_cursor == Some(true)
    })
}

fn press(tester: &mut WidgetTester, physical: PhysicalKeyboardKey, logical: LogicalKeyboardKey) {
    tester.send_key_down_event(physical, logical);
    tester.send_key_up_event(physical, logical);
    tester.pump();
}

fn down(tester: &mut WidgetTester) {
    press(
        tester,
        PhysicalKeyboardKey::ARROW_DOWN,
        LogicalKeyboardKey::ARROW_DOWN,
    );
}

fn up(tester: &mut WidgetTester) {
    press(
        tester,
        PhysicalKeyboardKey::ARROW_UP,
        LogicalKeyboardKey::ARROW_UP,
    );
}

/// The name under the icon the arrow keys are on; none while they are the search field's.
fn highlighted(tester: &WidgetTester) -> Option<String> {
    let highlight = find::by_type::<IconHighlight>();
    if highlight.evaluate(tester).is_empty() {
        return None;
    }
    let shown = find::descendant(highlight, find::by_type::<waft::Text>());
    Some(tester.widget(shown, |text: &waft::Text| {
        text.data.clone().unwrap_or_default()
    }))
}

/// No caret blinks in the empty field, which has the keyboard all the same: what is typed is
/// searched for, and the caret shows while the field holds something.
#[test]
fn the_empty_search_field_shows_no_caret_and_what_is_typed_is_searched_for() {
    let searched = Calls::new();
    let mut tester = showing(LauncherHome {
        on_search: searched.callback(),
        ..home(installed(1))
    });
    assert!(!shows_its_caret(&tester), "empty");
    tester.enter_text(find::by_type::<EditableText>(), "alp");
    tester.pump();
    assert_eq!(searched.made(), ["alp"]);
    assert!(shows_its_caret(&tester), "holding what was typed");
}

/// A search changed elsewhere, as the launcher's dismissal empties it, is put in the field.
#[test]
fn a_search_handed_from_elsewhere_is_put_in_the_field() {
    let mut tester = showing(home(HomeApps {
        search: "alp".to_owned(),
        ..installed(3)
    }));
    tester.pump_widget(in_fluent(home(installed(3))));
    let typed = tester.widget(find::by_type::<EditableText>(), |field: &EditableText| {
        field.controller.clone()
    });
    assert_eq!(tester.update(|app| typed.text_value(app).to_owned()), "");
}

/// Down enters the row of apps used often, Down again the grid; Up from the top row gives the
/// keys back to the field; Enter opens the app highlighted.
#[test]
fn the_arrow_keys_move_a_highlight_over_the_icons_which_enter_opens() {
    let opened = Calls::new();
    let mut apps = installed(10);
    apps.often_used = vec![id_of("Hotel")];
    let mut tester = showing(LauncherHome {
        body: FluentHomeBody {
            on_open: opened.callback(),
            ..home(apps.clone()).body
        },
        ..home(apps)
    });
    press(
        &mut tester,
        PhysicalKeyboardKey::ARROW_RIGHT,
        LogicalKeyboardKey::ARROW_RIGHT,
    );
    assert_eq!(highlighted(&tester), None, "Right is the field's");
    down(&mut tester);
    assert_eq!(
        highlighted(&tester).as_deref(),
        Some("Hotel"),
        "the row used often"
    );
    down(&mut tester);
    assert_eq!(highlighted(&tester).as_deref(), Some("Alpha"), "the grid");
    press(
        &mut tester,
        PhysicalKeyboardKey::ENTER,
        LogicalKeyboardKey::ENTER,
    );
    assert_eq!(opened.made(), [id_of("Alpha")]);
    up(&mut tester);
    up(&mut tester);
    assert_eq!(highlighted(&tester), None, "back in the field");
}

/// Enter with no icon highlighted opens the first shown.
#[test]
fn enter_opens_the_first_app_shown() {
    let opened = Calls::new();
    let apps = HomeApps {
        search: "o".to_owned(),
        ..installed(5)
    };
    let mut tester = showing(LauncherHome {
        body: FluentHomeBody {
            on_open: opened.callback(),
            ..home(apps.clone()).body
        },
        ..home(apps)
    });
    press(
        &mut tester,
        PhysicalKeyboardKey::ENTER,
        LogicalKeyboardKey::ENTER,
    );
    assert_eq!(opened.made(), [id_of("Bravo")]);
}

/// A highlight moved past what shows is scrolled into sight, down the grid and back up it.
#[test]
fn a_highlight_moved_out_of_sight_is_scrolled_into_it() {
    let mut tester = showing(home(installed(MANY.len())));
    let in_sight = |tester: &WidgetTester| {
        let grid = tester.get_rect(find::by_type::<CustomScrollView>());
        let highlight = tester.get_rect(find::by_type::<IconHighlight>());
        grid.top <= highlight.top && highlight.bottom <= grid.bottom
    };
    for _ in 0..5 {
        down(&mut tester);
        tester.pump();
        assert!(in_sight(&tester), "{:?}", highlighted(&tester));
    }
    assert_eq!(
        highlighted(&tester).as_deref(),
        Some("Yankee"),
        "the last row"
    );
    for _ in 0..4 {
        up(&mut tester);
        tester.pump();
        assert!(in_sight(&tester), "{:?}", highlighted(&tester));
    }
    assert_eq!(highlighted(&tester).as_deref(), Some("Alpha"));
}

/// The window having the focus again, as the launcher shows, no icon is highlighted.
#[test]
fn the_highlight_goes_once_the_window_has_the_focus_again() {
    let mut tester = showing(home(installed(3)));
    down(&mut tester);
    assert!(highlighted(&tester).is_some());
    let view = tester.view().id();
    for state in [ViewFocusState::Unfocused, ViewFocusState::Focused] {
        tester.shell().view_focus_changed(ViewFocusEvent {
            view_id: view,
            state,
            direction: ViewFocusDirection::Undefined,
        });
        tester.pump();
    }
    assert_eq!(highlighted(&tester), None);
}

/// A category chosen is a token before the field, which Backspace in the empty field takes
/// back.
#[test]
fn backspace_in_the_empty_field_takes_back_the_category_chosen() {
    let chosen = Calls::new();
    let apps = HomeApps {
        category: Some(Category::Games),
        ..installed(3)
    };
    let mut tester = showing(LauncherHome {
        body: FluentHomeBody {
            on_category: chosen.callback(),
            ..home(apps.clone()).body
        },
        ..home(apps)
    });
    assert_eq!(
        find::text(words::category(Category::Games))
            .evaluate(&tester)
            .len(),
        1
    );
    press(
        &mut tester,
        PhysicalKeyboardKey::BACKSPACE,
        LogicalKeyboardKey::BACKSPACE,
    );
    assert_eq!(chosen.made(), [None]);
}

/// "…" offers getting apps and the settings, each asked for by its page.
#[test]
fn more_asks_for_getting_apps_and_the_settings() {
    let shown = Calls::new();
    let apps = installed(1);
    let mut tester = showing(LauncherHome {
        body: FluentHomeBody {
            on_show_page: shown.callback(),
            ..home(apps.clone()).body
        },
        ..home(apps)
    });
    let more = FluentSymbol::More.glyph().to_string();
    for item in [words::GET_PROGRAMS, words::SETTINGS] {
        let glyph = more.clone();
        tester.tap(find::by_widget_predicate("…", move |_app, widget| {
            waft::downcast_widget::<FontIcon>(widget).is_some_and(|icon| icon.glyph == glyph)
        }));
        tester.pump_and_settle();
        tester.tap(find::text(item));
        tester.pump_and_settle();
    }
    assert_eq!(
        shown.made(),
        [
            LibraryPage::AppStore,
            LibraryPage::Settings(SettingsPage::Root)
        ]
    );
}

/// Given the quit, as on Windows and Linux, "…" offers Quit WaOS, which asks for it; not given
/// it, as on macOS, whose menu bar quits, it offers none.
#[test]
fn more_offers_quit_waos_where_the_home_is_given_it() {
    let quit = Calls::new();
    let mut tester = showing(LauncherHome {
        on_quit: Some(quit.listener()),
        ..home(installed(1))
    });
    let open_more = |tester: &mut WidgetTester| {
        let glyph = FluentSymbol::More.glyph().to_string();
        tester.tap(find::by_widget_predicate("…", move |_app, widget| {
            waft::downcast_widget::<FontIcon>(widget).is_some_and(|icon| icon.glyph == glyph)
        }));
        tester.pump_and_settle();
    };
    open_more(&mut tester);
    tester.tap(find::text(words::QUIT_WAOS));
    tester.pump_and_settle();
    assert_eq!(quit.made().len(), 1);

    let mut tester = showing(home(installed(1)));
    open_more(&mut tester);
    assert!(find::text(words::QUIT_WAOS).evaluate(&tester).is_empty());
}
