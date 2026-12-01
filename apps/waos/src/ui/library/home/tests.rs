//! The home's rules over values: what it is handed is shown in the order of the apps' names,
//! narrowed by the search and the category, with the apps used often in a row of their own, an
//! app's first install as how far it is, and its controls tell their callbacks.

use std::time::Duration;

use waft::testing::find;
use waft::ui::ViewPadding;
use waft::{CustomScrollView, Offset, Opacity, Semantics};
use waft_widgets::testing::WidgetTester;
use waos::packages::{Caller, InstallProgress, InstallSessionInfo};
use waos_engine::{AddressSpace, CodeExecution, CustomCodeMemory};
use waos_package::{Category, ProgramId};

use super::cupertino::CupertinoHome;
use super::fluent::{FluentHome, FluentHomeBody};
use super::icon_grid::SectionLine;
use super::{HomeApps, HomeEntry, is_searched_for};
use crate::state::library::LibraryPage;
use crate::ui::library::icon_actions::IconAction;
use crate::ui::library::jit_badge::shows_jit_badge;
use crate::ui::library::program_icon::{IconProgress, ProgramIcon, ProgressOverIcon};
use crate::ui::library::words;
use crate::ui::test_pages::{
    Calls, desktop_tester, ignored, in_cupertino, in_fluent, phone_tester,
};

fn id_of(name: &str) -> ProgramId {
    let word: String = name.chars().filter(char::is_ascii_alphabetic).collect();
    format!("dev.example.{}", word.to_lowercase())
        .parse()
        .expect("an id")
}

/// The installed app named `name`, filed under `category`.
fn app(name: &str, category: Option<Category>) -> HomeEntry {
    HomeEntry {
        id: id_of(name),
        name: name.to_owned(),
        version: Some("1.0.0".to_owned()),
        icon: None,
        category,
        running: false,
        status: None,
        progress: None,
        actions: vec![IconAction::Settings, IconAction::Remove],
    }
}

/// The apps named `names` installed, in that order, nothing searched.
fn installed(names: &[&str]) -> HomeApps {
    HomeApps {
        installed: names.iter().map(|name| app(name, None)).collect(),
        ..HomeApps::default()
    }
}

/// The body over `apps`, its callbacks ignored but for what a test gives.
fn body(apps: HomeApps) -> FluentHomeBody {
    FluentHomeBody {
        apps,
        recording: None,
        highlighted: None,
        on_open: ignored(),
        on_show_page: ignored(),
        on_category: ignored(),
        on_icon_action: ignored(),
    }
}

fn cupertino_home(apps: HomeApps) -> CupertinoHome {
    CupertinoHome {
        apps,
        recording: None,
        jit: false,
        on_open: ignored(),
        on_long_press: ignored(),
        on_show_page: ignored(),
    }
}

/// Where the one text `text` is drawn, at its top left.
fn place_of(tester: &WidgetTester, text: &str) -> Offset {
    tester.get_top_left(find::text(text))
}

/// The names of `names` that show, in the order a reader reads them: row by row, each from
/// left to right.
fn reading_order(tester: &WidgetTester, names: &[&str]) -> Vec<String> {
    let mut shown: Vec<(Offset, String)> = names
        .iter()
        .filter(|name| !find::text(name).evaluate(tester).is_empty())
        .map(|name| (place_of(tester, name), (*name).to_owned()))
        .collect();
    shown.sort_by(|(a, _), (b, _)| a.dy().total_cmp(&b.dy()).then(a.dx().total_cmp(&b.dx())));
    shown.into_iter().map(|(_, name)| name).collect()
}

#[test]
fn a_program_is_searched_for_by_any_part_of_its_name_whatever_the_case() {
    assert!(is_searched_for("Hardware buffers", "buff"));
    assert!(is_searched_for("Hardware buffers", "HARD"));
    assert!(is_searched_for("Gallery", " gall "));
    assert!(!is_searched_for("Gallery", "tri"));
}

#[test]
fn every_program_is_shown_while_nothing_is_typed() {
    assert!(is_searched_for("Gallery", ""));
    assert!(is_searched_for("Gallery", "  "));
}

/// The grid orders the apps by name whatever their case, not in the order it is handed them.
#[test]
fn the_grid_lists_the_apps_from_a_to_z_by_name() {
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(body(installed(&[
        "zulu", "Alpha", "mike", "Bravo",
    ]))));
    assert_eq!(
        reading_order(&tester, &["zulu", "Alpha", "mike", "Bravo"]),
        ["Alpha", "Bravo", "mike", "zulu"]
    );
}

/// While the user searches, the grid shows the apps whose name holds what was typed, and one
/// line where none does.
#[test]
fn the_grid_shows_the_apps_searched_for_and_says_so_where_none_is() {
    let mut tester = desktop_tester();
    let searched = |search: &str| HomeApps {
        search: search.to_owned(),
        ..installed(&["Triangle", "Gallery", "Trap"])
    };
    tester.pump_widget(in_fluent(body(searched("TR"))));
    assert_eq!(
        reading_order(&tester, &["Triangle", "Gallery", "Trap"]),
        ["Trap", "Triangle"]
    );
    tester.pump_widget(in_fluent(body(searched("xyz"))));
    assert_eq!(
        find::text(words::NO_PROGRAMS_FOUND).evaluate(&tester).len(),
        1
    );
}

/// A chip stands for each category the apps are filed under, in the categories' order; a tap
/// on one asks for its apps alone, and while one category shows, only its apps do and no chip.
#[test]
fn a_categorys_chip_asks_for_its_apps_alone_which_show_without_the_chips() {
    let mut tester = desktop_tester();
    let filed = HomeApps {
        installed: vec![
            app("Chess", Some(Category::Games)),
            app("Notes", Some(Category::Productivity)),
            app("Solitaire", Some(Category::Games)),
        ],
        ..HomeApps::default()
    };
    let chosen = Calls::new();
    tester.pump_widget(in_fluent(FluentHomeBody {
        on_category: chosen.callback(),
        ..body(filed.clone())
    }));
    let (games, productivity) = (
        words::category(Category::Games),
        words::category(Category::Productivity),
    );
    assert!(place_of(&tester, games).dx() < place_of(&tester, productivity).dx());
    tester.tap(find::text(games));
    assert_eq!(chosen.made(), [Some(Category::Games)]);

    tester.pump_widget(in_fluent(body(HomeApps {
        category: Some(Category::Games),
        ..filed
    })));
    assert!(find::text(games).evaluate(&tester).is_empty(), "no chips");
    assert_eq!(
        reading_order(&tester, &["Chess", "Notes", "Solitaire"]),
        ["Chess", "Solitaire"]
    );
}

/// Where the apps fill more than a row, those started most lately stand in a row of their own
/// over the others, the most started first, each still in its place among all of them.
#[test]
fn the_apps_started_most_lately_stand_in_a_row_over_all_of_them() {
    let names = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf",
    ];
    let mut tester = phone_tester();
    tester.pump_widget(in_cupertino(cupertino_home(HomeApps {
        often_used: vec![id_of("Golf"), id_of("Bravo")],
        ..installed(&names)
    })));
    let (golfs, bravos) = (
        find::text("Golf").evaluate(&tester),
        find::text("Bravo").evaluate(&tester),
    );
    assert_eq!(
        (golfs.len(), bravos.len()),
        (2, 2),
        "in the row and among all"
    );
    let first_row = |name: &str| tester.get_top_left(find::text(name).first());
    assert!(
        (first_row("Golf").dy() - first_row("Bravo").dy()).abs() < 1.0,
        "one row"
    );
    assert!(
        first_row("Golf").dx() < first_row("Bravo").dx(),
        "the most started first"
    );
    assert!(
        first_row("Golf").dy() < place_of(&tester, "Alpha").dy(),
        "over the others"
    );
    assert_eq!(
        find::by_type::<SectionLine>().evaluate(&tester).len(),
        1,
        "a line between"
    );
}

/// With no app used often, no row stands over the others, and no line.
#[test]
fn with_no_app_used_often_no_row_stands_over_the_others() {
    let mut tester = phone_tester();
    tester.pump_widget(in_cupertino(cupertino_home(installed(&[
        "Alpha", "Bravo", "Charlie", "Delta", "Echo",
    ]))));
    assert_eq!(find::text("Alpha").evaluate(&tester).len(), 1);
    assert!(find::by_type::<SectionLine>().evaluate(&tester).is_empty());
}

/// While the user searches, the apps searched for alone show, with no row of those used often.
#[test]
fn a_search_shows_no_row_of_the_apps_used_often() {
    let mut tester = phone_tester();
    tester.pump_widget(in_cupertino(cupertino_home(HomeApps {
        often_used: vec![id_of("Golf")],
        search: "golf".to_owned(),
        ..installed(&["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Golf"])
    })));
    assert_eq!(find::text("Golf").evaluate(&tester).len(), 1);
}

/// With nothing installed the home says so, and its button asks for the store.
#[test]
fn the_empty_homes_button_asks_for_the_store() {
    let mut tester = phone_tester();
    let shown = Calls::new();
    tester.pump_widget(in_cupertino(CupertinoHome {
        on_show_page: shown.callback(),
        ..cupertino_home(HomeApps::default())
    }));
    assert_eq!(find::text(words::NO_PROGRAMS).evaluate(&tester).len(), 1);
    tester.tap(find::text(words::GET_PROGRAMS));
    assert_eq!(shown.made(), [LibraryPage::AppStore]);
}

/// A tap on an icon asks to open its app; holding it, for its actions.
#[test]
fn a_tap_on_an_icon_opens_its_app_and_holding_it_asks_for_its_actions() {
    let mut tester = phone_tester();
    let (opened, held) = (Calls::new(), Calls::new());
    tester.pump_widget(in_cupertino(CupertinoHome {
        on_open: opened.callback(),
        on_long_press: held.callback(),
        ..cupertino_home(installed(&["Triangle"]))
    }));
    tester.tap(find::text("Triangle"));
    tester.long_press(find::text("Triangle"));
    assert_eq!(opened.made(), [id_of("Triangle")]);
    assert_eq!(held.made(), [id_of("Triangle")]);
}

/// An app's first install, as its session is under way: its tile keeps the name the install was
/// asked with under its icon, which shows how far the download is, as iOS's home screen shows an
/// app it downloads; a tap or a hold on it asks nothing, as there is nothing to open until the
/// app is installed.
#[test]
fn an_apps_first_install_shows_its_name_and_its_progress_on_its_icon_and_opens_nothing() {
    let session = InstallSessionInfo {
        session_id: 1,
        app: id_of("Notes"),
        name: Some("Notes".to_owned()),
        icon: None,
        caller: Caller::User,
        progress: InstallProgress::Receiving {
            received: 45,
            total: Some(100),
        },
    };
    let mut tester = phone_tester();
    let (opened, held) = (Calls::new(), Calls::new());
    tester.pump_widget(in_cupertino(CupertinoHome {
        on_open: opened.callback(),
        on_long_press: held.callback(),
        ..cupertino_home(HomeApps {
            installing: vec![HomeEntry::installing(&session)],
            ..installed(&["Triangle"])
        })
    }));
    assert_eq!(find::text("Notes").evaluate(&tester).len(), 1);
    let progress = find::by_widget_predicate("the icon's progress", |_app, widget| {
        waft::downcast_widget::<ProgressOverIcon>(widget)
            .is_some_and(|over| over.progress == IconProgress::Determinate(0.45))
    });
    assert_eq!(progress.evaluate(&tester).len(), 1);

    tester.tap(find::text("Notes"));
    tester.long_press(find::text("Notes"));
    assert!(opened.made().is_empty() && held.made().is_empty());
}

/// On a phone with a status bar over its view and a home indicator under it, the home's icons
/// start under the navigation bar and end over the indicator, scrolled to their end, as Flutter's
/// `SafeArea` keeps a page.
#[test]
fn the_home_keeps_its_icons_between_the_status_bar_and_the_home_indicator() {
    let mut tester = phone_tester();
    let (status_bar, home_indicator) = (47.0, 34.0);
    let ratio = tester.device_pixel_ratio();
    let padding = ViewPadding {
        top: status_bar * ratio,
        bottom: home_indicator * ratio,
        ..ViewPadding::ZERO
    };
    tester.view().set_padding(padding);
    tester.view().set_view_padding(padding);
    let names: Vec<String> = ['A', 'B']
        .into_iter()
        .flat_map(|first| ('a'..='t').map(move |second| format!("{first}{second}")))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    tester.pump_widget(in_cupertino(cupertino_home(installed(&names))));
    let navigation_bar = 44.0;
    assert!(tester.get_rect(find::text("Aa")).top >= status_bar + navigation_bar);

    tester.drag(
        find::by_type::<CustomScrollView>().first(),
        Offset::new(0.0, -5000.0),
    );
    tester.pump_and_settle();
    let screen = tester.get_rect(find::by_type::<CustomScrollView>().first());
    assert!(tester.get_rect(find::text("Bt")).bottom <= screen.bottom - home_indicator);
}

/// A long name spans its tile, cut with an ellipsis, not measured to nothing.
#[test]
fn a_long_name_is_laid_out_across_its_tile() {
    let mut tester = phone_tester();
    let name = "Notes with a rather long name of many words";
    tester.pump_widget(in_cupertino(cupertino_home(installed(&[name]))));
    let label = tester.get_size(find::text(name));
    let icon = tester.get_size(find::by_type::<ProgramIcon>());
    assert!(label.width() > icon.width(), "{label:?}");
}

/// More apps than one row of the desktop's grid holds, named so their order is plain.
const OVER_A_ROW: [&str; 10] = [
    "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliett",
];

/// Where the grid scrolls, and where the line between its sections is.
fn grid_and_line(tester: &WidgetTester) -> (waft::Rect, waft::Rect) {
    (
        tester.get_rect(find::by_type::<CustomScrollView>()),
        tester.get_rect(find::by_type::<SectionLine>()),
    )
}

/// On a desktop, with no app used often, the line is the grid's top and the room above the first
/// row is the grid's own, so the icons scroll up to the line with no gap.
#[test]
fn with_no_app_used_often_the_desktops_line_is_the_grids_top() {
    let mut tester = desktop_tester();
    tester.pump_widget(in_fluent(body(installed(&OVER_A_ROW))));
    let (grid, line) = grid_and_line(&tester);
    let icon = tester.get_rect(find::by_type::<ProgramIcon>().first());
    assert_eq!(line.top, grid.top, "no gap over the line");
    assert!(icon.top > line.bottom, "room above the first row, inside");
}

/// On a desktop the line scrolls up with the first row and stays at the grid's top once there,
/// the icons passing beneath it.
#[test]
fn the_desktops_line_stays_at_the_top_once_scrolled_there() {
    let mut tester = desktop_tester();
    // Forty apps, from App AA to App BN: rows more than the card shows.
    let names: Vec<String> = (0..40u8)
        .map(|n| {
            format!(
                "App {}{}",
                char::from(b'A' + n / 26),
                char::from(b'A' + n % 26)
            )
        })
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    tester.pump_widget(in_fluent(body(HomeApps {
        often_used: vec![id_of("App AH")],
        ..installed(&names)
    })));
    let (grid, line) = grid_and_line(&tester);
    assert!(line.top > grid.top, "under the first row");
    tester.drag(
        find::by_type::<CustomScrollView>(),
        Offset::new(0.0, -600.0),
    );
    tester.pump_and_settle();
    let (grid, line) = grid_and_line(&tester);
    assert_eq!(
        line.top, grid.top,
        "at the top, the first row gone above it"
    );
}

/// As a search narrows the icons, one still shown slides to its new place, and is there once the
/// motion ends; an icon the search brings back fades in.
#[test]
fn an_icon_slides_to_its_new_place_as_a_search_narrows_the_icons() {
    let mut tester = desktop_tester();
    let searched = |search: &str| {
        in_fluent(body(HomeApps {
            search: search.to_owned(),
            ..installed(&OVER_A_ROW)
        }))
    };
    let fading_in = |tester: &WidgetTester| {
        find::by_widget_predicate("an icon fading in", |_app, widget| {
            waft::downcast_widget::<Opacity>(widget).is_some_and(|icon| icon.opacity < 1.0)
        })
        .evaluate(tester)
        .len()
    };
    tester.pump_widget(searched(""));
    let before = place_of(&tester, "Hotel");
    assert_eq!(
        fading_in(&tester),
        0,
        "the icons the home opens with are there at once"
    );

    // Delta, Foxtrot, Hotel and Juliett have a "t": Hotel goes up to the first row.
    tester.pump_widget(searched("t"));
    tester.pump_by(Duration::from_millis(32));
    let sliding = place_of(&tester, "Hotel");
    tester.pump_and_settle();
    let after = place_of(&tester, "Hotel");
    assert!(
        after.dy() < sliding.dy() && sliding.dy() < before.dy(),
        "{before:?}, {sliding:?}, {after:?}"
    );

    tester.pump_widget(searched(""));
    tester.pump_by(Duration::from_millis(32));
    assert!(fading_in(&tester) > 0, "the icons that come back");
    tester.pump_and_settle();
    assert_eq!(fading_in(&tester), 0);
    assert_eq!(place_of(&tester, "Hotel"), before, "back in its place");
}

/// Code memory that is never asked anything: what a test hands to make native code's value whose
/// memory needs help, as iOS's from a debugger.
struct UnusedCodeMemory;

impl CustomCodeMemory for UnusedCodeMemory {
    fn required_alignment(&self) -> usize {
        unreachable!("the home reads only the value")
    }
    fn publish_executable(&self, _: *const u8, _: usize) -> wasmtime::Result<()> {
        unreachable!("the home reads only the value")
    }
    fn unpublish_executable(&self, _: *const u8, _: usize) -> wasmtime::Result<()> {
        unreachable!("the home reads only the value")
    }
}

/// Each way apps' code runs, with whether the JIT badge is for it.
fn executions() -> [(CodeExecution, bool); 3] {
    [
        (
            CodeExecution::Native {
                memory: Some(std::sync::Arc::new(UnusedCodeMemory)),
                address_space: AddressSpace::Small,
            },
            true,
        ),
        (CodeExecution::default(), false),
        (CodeExecution::Interpreted, false),
    ]
}

/// How many JIT badges show, found by what a screen reader says of one.
fn jit_badges(tester: &WidgetTester) -> usize {
    find::by_widget_predicate("the JIT badge", |_, widget| {
        (widget.as_any().downcast_ref::<Semantics>()).is_some_and(|semantics| {
            semantics.properties.label.as_deref() == Some(words::JIT_BADGE_SAID)
        })
    })
    .evaluate(tester)
    .len()
}

#[test]
fn a_phone_home_shows_the_jit_badge_only_for_native_code_whose_memory_needs_help() {
    for (execution, shown) in executions() {
        let mut tester = phone_tester();
        tester.pump_widget(in_cupertino(CupertinoHome {
            jit: shows_jit_badge(&execution),
            ..cupertino_home(installed(&["Triangle"]))
        }));
        assert_eq!(jit_badges(&tester), usize::from(shown), "{execution:?}");
    }
}

#[test]
fn a_desktop_home_shows_the_jit_badge_only_for_native_code_whose_memory_needs_help() {
    for (execution, shown) in executions() {
        let mut tester = desktop_tester();
        tester.pump_widget(in_fluent(FluentHome {
            body: body(installed(&["Triangle"])),
            jit: shows_jit_badge(&execution),
        }));
        assert_eq!(jit_badges(&tester), usize::from(shown), "{execution:?}");
    }
}
