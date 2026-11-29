//! The library's settings pages on a desktop of the tests' own (`state::library::test_desktop`), at
//! a desktop's size in the launcher and at a phone's in its window: the first page leads to each
//! app's settings and back, in either layout, and a program's settings open from its icon; no page
//! offers a switch of commands, since machines are picked, and the first page offers no page of
//! WaOS's own settings where it has none; and on a phone's page a setting that is on or off is a
//! switch on a row naming it, a tap on the switch or the row changing it, and a program's switch
//! that follows the setting for every program says so.

use waft::Icon;
use waft::ui::{Rect, TargetPlatform, ViewId};
use waft_cupertino::{CupertinoIcons, CupertinoNavigationBar, CupertinoSwitch};
use waft_winui::{FluentSymbol, FontIcon};
use waos::permissions::{GlobalSettings, NetworkGrant, Setting};
use waos_package::ProgramId;

use super::home::fluent::FluentHome;
use super::test_steps::{in_launcher, installs, on_phone};
use super::words;
use crate::logic::permissions::Permission;
use crate::state::library::test_desktop::LibraryDesktop;
use crate::state::library::{AppDetail, LibraryPage, SettingsPage};
use crate::ui::launcher::home::LauncherHome;

const TRIANGLE: &str = "dev.example.triangle";

fn triangle() -> ProgramId {
    TRIANGLE.parse().unwrap()
}

/// Opens the page of `permission`, which shows its default: the settings, Permissions, then the
/// kind.
fn open_permission(desktop: &mut LibraryDesktop, view: ViewId, permission: Permission) {
    open_settings(desktop, view);
    desktop.tap(view, words::PERMISSIONS);
    tap_permission(desktop, view, permission);
}

/// On the list of permissions, taps the row of `permission`, scrolled to where the list is
/// longer than its page.
fn tap_permission(desktop: &mut LibraryDesktop, view: ViewId, permission: Permission) {
    let row = words::permission_name(permission);
    if !desktop.shows(row) {
        let first = words::permission_name(Permission::ALL[0]);
        desktop.scroll_until_visible(view, row, first, SCROLL_STEP);
    }
    desktop.tap(view, row);
}

/// From a kind's page, opens the page of `permission` instead, as the user goes back to
/// Permissions and on.
fn go_to_permission(desktop: &mut LibraryDesktop, view: ViewId, permission: Permission) {
    back_once(desktop, view);
    tap_permission(desktop, view, permission);
}

/// Opens the settings' first page from the launcher's "…", or the home's gear, in either layout.
fn open_settings(desktop: &mut LibraryDesktop, view: ViewId) {
    if desktop.has::<LauncherHome>() {
        let more = FluentSymbol::More.glyph().to_string();
        desktop.tap_widget::<FontIcon>(view, |icon| icon.glyph == more);
        desktop.tap(view, words::SETTINGS);
    } else if desktop.has::<FluentHome>() {
        let gear = FluentSymbol::Settings.glyph().to_string();
        desktop.tap_widget::<FontIcon>(view, |icon| icon.glyph == gear);
    } else {
        let gear = CupertinoIcons::gear_alt().code_point;
        desktop.tap_widget::<Icon>(view, |icon| {
            icon.icon
                .as_ref()
                .is_some_and(|icon| icon.code_point == gear)
        });
    }
}

/// Opens the settings of the program `name` from its icon's actions: a right click in the
/// launcher, a long press on the phone.
fn open_settings_from_icon(desktop: &mut LibraryDesktop, view: ViewId, name: &str) {
    if desktop.has::<LauncherHome>() || desktop.has::<FluentHome>() {
        desktop.right_click(view, name);
    } else {
        desktop.long_press(view, name);
    }
    desktop.tap(view, words::SETTINGS);
}

/// Opens the page of `permission` for the app `name`: the app's page from its icon, then the
/// kind.
fn open_app_permission(
    desktop: &mut LibraryDesktop,
    view: ViewId,
    name: &str,
    permission: Permission,
) {
    open_settings_from_icon(desktop, view, name);
    let kind = words::permission_name(permission);
    desktop.scroll_until_visible(view, kind, words::PERMISSIONS, SCROLL_STEP);
    desktop.tap(view, kind);
}

/// Opens the page of what is the app `name`'s alone, `detail`: the app's page from its icon,
/// then the row.
fn open_app_detail(desktop: &mut LibraryDesktop, view: ViewId, name: &str, detail: AppDetail) {
    open_settings_from_icon(desktop, view, name);
    let row = words::app_detail_name(detail);
    desktop.scroll_until_visible(view, row, words::PERMISSIONS, SCROLL_STEP);
    desktop.tap(view, row);
}

/// Goes back to the home from a settings page, in either layout: to the settings' first page,
/// and from there to the home.
fn back(desktop: &mut LibraryDesktop, view: ViewId) {
    while desktop.read(|library| *library.page() != LibraryPage::Home) {
        back_once(desktop, view);
    }
}

/// Goes back from a settings page to the page it was opened over, in either layout.
fn back_once(desktop: &mut LibraryDesktop, view: ViewId) {
    if desktop.has::<CupertinoNavigationBar>() {
        let back = CupertinoIcons::back().code_point;
        desktop.tap_widget::<Icon>(view, |icon| {
            icon.icon
                .as_ref()
                .is_some_and(|icon| icon.code_point == back)
        });
    } else {
        let back = FluentSymbol::Back.glyph().to_string();
        desktop.tap_widget::<FontIcon>(view, |icon| icon.glyph == back);
    }
}

#[test]
fn the_settings_first_page_leads_to_each_apps_settings_and_back_in_either_layout() {
    let layouts: [fn() -> (LibraryDesktop, ViewId); 2] = [in_launcher, on_phone];
    for layout in layouts {
        let (mut desktop, view) = layout();
        installs(
            &mut desktop,
            TRIANGLE,
            "Triangle",
            waos::testing::installs::EMPTY_COMPONENT,
        );
        let page = |desktop: &LibraryDesktop| desktop.read(|library| library.page().clone());
        open_settings(&mut desktop, view);
        assert_eq!(page(&desktop), LibraryPage::Settings(SettingsPage::Root));
        assert!(
            desktop.shows(words::PERMISSIONS) && desktop.shows(words::APPS),
            "{:?}",
            desktop.labels()
        );
        desktop.tap(view, "Triangle");
        assert_eq!(
            page(&desktop),
            LibraryPage::Settings(SettingsPage::App(triangle()))
        );
        assert!(desktop.shows("Triangle"), "{:?}", desktop.labels());
        back_once(&mut desktop, view);
        assert_eq!(page(&desktop), LibraryPage::Settings(SettingsPage::Root));
        back_once(&mut desktop, view);
        assert_eq!(page(&desktop), LibraryPage::Home);
    }
}

/// How far the tests' wheel scrolls a settings page at a time.
const SCROLL_STEP: f64 = 200.0;

#[test]
fn no_page_offers_commands_in_the_launcher_or_on_the_phone() {
    let (mut desktop, view) = in_launcher();
    installs(
        &mut desktop,
        TRIANGLE,
        "Triangle",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    open_permission(&mut desktop, view, Permission::Network);
    assert!(desktop.shows(words::NETWORK), "{:?}", desktop.labels());
    assert!(!desktop.shows("Commands") && !desktop.shows("Any command"));
    back(&mut desktop, view);
    open_app_detail(&mut desktop, view, "Triangle", AppDetail::Machines);
    assert!(
        desktop.shows(words::MACHINES_AS_YOU),
        "{:?}",
        desktop.labels()
    );
    assert!(!desktop.shows("Commands") && !desktop.shows("Any command"));

    let (mut desktop, view) = on_phone();
    open_permission(&mut desktop, view, Permission::Network);
    assert!(desktop.shows(words::NETWORK), "{:?}", desktop.labels());
    assert!(!desktop.shows("Commands") && !desktop.shows("Any command"));
}

#[test]
fn a_programs_settings_open_from_its_icon_in_the_launcher() {
    let (mut desktop, view) = in_launcher();
    installs(
        &mut desktop,
        TRIANGLE,
        "Triangle",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    open_settings_from_icon(&mut desktop, view, "Triangle");
    assert!(desktop.shows("Triangle"), "{:?}", desktop.labels());
}

/// What reads one setting that is on or off from the settings for every program.
type GlobalValue = fn(&GlobalSettings) -> bool;

/// Each setting that is on or off, by the kind whose page shows it, the name its row shows, and
/// its value for every program.
fn on_off_settings() -> [(Permission, &'static str, GlobalValue); 5] {
    [
        (Permission::Network, words::NETWORK, |settings| {
            settings.network.on
        }),
        (Permission::LocalNetwork, words::LOCAL_NETWORK, |settings| {
            settings.local_network
        }),
        (Permission::Clipboard, words::CLIPBOARD_READ, |settings| {
            settings.clipboard_read
        }),
        (Permission::Clipboard, words::CLIPBOARD_WRITE, |settings| {
            settings.clipboard_write
        }),
        (
            Permission::ActivityRecord,
            words::RECORD_EVERY,
            |settings| settings.record,
        ),
    ]
}

/// The value the switch on the row named `name` shows.
fn switch_shows(desktop: &LibraryDesktop, name: &str) -> bool {
    desktop
        .widget_beside::<CupertinoSwitch>(name)
        .unwrap_or_else(|| panic!("no switch beside {name:?}: {:?}", desktop.labels()))
        .value
}

/// Where the label `text` is drawn.
fn label_bounds(desktop: &LibraryDesktop, text: &str) -> Rect {
    desktop
        .bounds_of::<waft::Text>(&|label| label.data.as_deref() == Some(text))
        .unwrap_or_else(|| panic!("no label {text:?}: {:?}", desktop.labels()))
}

#[test]
fn each_setting_that_is_on_or_off_is_a_switch_on_a_row_naming_it_on_the_phone() {
    let (mut desktop, view) = on_phone();
    open_permission(&mut desktop, view, Permission::Network);
    assert!(!desktop.shows(words::ON) && !desktop.shows(words::OFF));
    assert!(
        desktop.shows(words::ANY_DOMAIN),
        "a choice among named things is a list, its choice checked"
    );
    for (permission, name, value) in on_off_settings() {
        go_to_permission(&mut desktop, view, permission);
        let global = desktop.shell.waos.settings().unwrap().global().unwrap();
        assert_eq!(switch_shows(&desktop, name), value(&global), "{name}");
        let switch = desktop.bounds_beside::<CupertinoSwitch>(name).unwrap();
        assert!(
            label_bounds(&desktop, name).right >= switch.left,
            "{name} spans its row up to the switch, so a name too long for it is cut with an ellipsis, not measured to nothing"
        );
    }
    go_to_permission(&mut desktop, view, Permission::Notifications);
    assert!(desktop.shows(words::ALLOW), "the notifications' choice too");
}

#[test]
fn a_tap_on_a_switch_or_on_its_row_changes_the_setting_on_the_phone() {
    let (mut desktop, view) = on_phone();
    open_permission(&mut desktop, view, Permission::LocalNetwork);
    let local_network = |desktop: &LibraryDesktop| {
        desktop
            .shell
            .waos
            .settings()
            .unwrap()
            .global()
            .unwrap()
            .local_network
    };
    let before = local_network(&desktop);
    desktop.tap_beside::<CupertinoSwitch>(view, words::LOCAL_NETWORK);
    assert_eq!(local_network(&desktop), !before, "the switch's tap");
    assert_eq!(switch_shows(&desktop, words::LOCAL_NETWORK), !before);
    desktop.tap(view, words::LOCAL_NETWORK);
    assert_eq!(local_network(&desktop), before, "the row's tap");
    assert_eq!(switch_shows(&desktop, words::LOCAL_NETWORK), before);
}

#[test]
fn a_programs_switch_says_it_follows_the_setting_for_every_program_on_the_phone() {
    let (mut desktop, view) = on_phone();
    installs(
        &mut desktop,
        TRIANGLE,
        "Triangle",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    open_app_permission(&mut desktop, view, "Triangle", Permission::Network);
    let global = desktop.shell.waos.settings().unwrap().global().unwrap();
    assert_eq!(switch_shows(&desktop, words::NETWORK), global.network.on);
    assert!(
        desktop.shows(words::FOLLOWS_GLOBAL),
        "{:?}",
        desktop.labels()
    );
    assert!(!desktop.shows(words::USE_GLOBAL));

    desktop.tap(view, words::NETWORK);
    let own = desktop
        .shell
        .waos
        .settings()
        .unwrap()
        .of(&triangle())
        .unwrap();
    assert_eq!(
        own.network,
        Setting::Own(NetworkGrant {
            on: !global.network.on,
            ..global.network.clone()
        }),
        "the program's own, from the setting for every program"
    );
    assert_eq!(switch_shows(&desktop, words::NETWORK), !global.network.on);
    assert!(desktop.shows(words::USE_GLOBAL), "{:?}", desktop.labels());
    assert_eq!(
        desktop
            .shell
            .waos
            .settings()
            .unwrap()
            .global()
            .unwrap()
            .network
            .on,
        global.network.on,
        "only this program's"
    );

    desktop.tap(view, words::USE_GLOBAL);
    let own = desktop
        .shell
        .waos
        .settings()
        .unwrap()
        .of(&triangle())
        .unwrap();
    assert_eq!(own.network, Setting::Global);
    assert_eq!(switch_shows(&desktop, words::NETWORK), global.network.on);
}

#[test]
fn the_general_page_says_nothing_of_the_phone_s_files_where_waos_reaches_what_its_user_does() {
    let (mut desktop, view) = in_launcher();
    open_settings(&mut desktop, view);
    desktop.tap(view, words::WAOS_SETTINGS);
    assert!(
        desktop.shows(words::keep_in_dock(TargetPlatform::MacOS)),
        "{:?}",
        desktop.labels()
    );
    assert!(!desktop.shows(words::PHONE_FILES), "{:?}", desktop.labels());
}
