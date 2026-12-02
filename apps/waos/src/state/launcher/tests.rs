//! The launcher's window and what summons it, on a desktop's shell of the tests' own
//! (`state::test_shell`) whose one screen leaves a menu bar and a Dock out of its visible frame,
//! drawing nothing: summoned at launch, the launcher's window is asked for as a borderless,
//! see-through card with a shadow, shown in the middle of the screen; started closed it has no
//! window until it is summoned, or on Linux is minimized from the start; the system's close command
//! hides it and keeps its window; dismissed, it comes back on the library's grid with nothing
//! searched; a package opened with WaOS summons it with the question; and WaOS kept in the Dock has
//! no icon in the menu bar, and not kept there it has one, whose click summons the launcher, and
//! whose menu has Quit WaOS on Windows and Linux.
//!
//! What the launcher shows and does at a key is `ui::launcher`'s tests'.

use std::rc::Rc;

use waft::ui::{
    HostWindow as _, MenuEntry, Offset, TargetPlatform, View as _, WindowBackground, WindowLevel,
};
use waft_test::{MockTrayIcons, TestWindow};

use waos_package::Category;

use crate::logic::command_line::LibraryPlace;
use crate::state::library::{LibraryPage, Question};
use crate::state::test_shell::{Environment, TestShell};
use crate::ui::library::words;

const TRIANGLE: &str = "dev.example.triangle";

/// macOS's desktop, the launcher summoned at launch, or closed, as `place` says.
fn desktop(place: LibraryPlace) -> TestShell {
    TestShell::start(Environment::launcher(place))
}

/// The desktop of `system`, the launcher closed at launch.
fn started_closed_on(system: TargetPlatform) -> TestShell {
    TestShell::start(Environment {
        system,
        ..Environment::launcher(LibraryPlace::ClosedLauncher)
    })
}

/// The launcher's window: the first window made.
fn launcher_window(desktop: &TestShell) -> Rc<TestWindow> {
    Rc::clone(desktop.windows().first().expect("the launcher's window"))
}

/// Whether the launcher is on screen: shown, and not minimized.
fn is_on_screen(desktop: &TestShell) -> bool {
    let window = launcher_window(desktop);
    window.is_shown() && !window.is_minimized()
}

/// Something summons the launcher, as a click on WaOS's Dock icon does.
fn summon(desktop: &mut TestShell) {
    let launcher = desktop.launcher();
    desktop.update(&launcher, |launcher, cx| {
        launcher.summoned("WaOS's Dock icon was clicked", cx);
    });
}

/// The launcher is dismissed, as Escape does.
fn dismiss(desktop: &mut TestShell) {
    let launcher = desktop.launcher();
    desktop.update(&launcher, |launcher, cx| launcher.dismissed(cx));
}

#[test]
fn summoned_at_launch_the_launcher_asks_for_a_floating_card_shown_in_the_middle_of_the_screen() {
    let desktop = desktop(LibraryPlace::Launcher);
    let window = launcher_window(&desktop);
    let config = window.config();
    assert!(!config.decorations && !config.resizable && config.shadow);
    assert_eq!(config.background, WindowBackground::Transparent);
    assert_eq!(config.level, WindowLevel::AlwaysOnTop);
    assert_eq!(
        window.test_view().initial_data().as_deref(),
        Some(crate::state::launcher::LAUNCHER_VIEW)
    );
    assert!(
        config.visible,
        "made shown, it shows with its first frame drawn"
    );
    let [left, top] = config.position.expect("placed as it is made");
    let [width, height] = config.size;
    assert_eq!(
        Offset::new(left + width / 2.0, top + height / 2.0),
        Offset::new(864.0, 540.0)
    );
}

#[test]
fn started_closed_on_macos_the_launcher_has_no_window_until_it_is_summoned() {
    let mut desktop = desktop(LibraryPlace::ClosedLauncher);
    assert!(desktop.windows().is_empty(), "nothing on screen but apps");
    summon(&mut desktop);
    desktop.run_until("the launcher's window", |desktop| {
        desktop.windows_made() == 1
    });
    assert!(is_on_screen(&desktop));
}

#[test]
fn started_closed_on_linux_the_launcher_is_minimized_from_the_start() {
    let desktop = started_closed_on(TargetPlatform::Linux);
    let window = launcher_window(&desktop);
    assert!(window.is_shown() && window.is_minimized());
}

#[test]
fn the_systems_close_command_hides_the_launcher_and_keeps_its_window() {
    let mut desktop = desktop(LibraryPlace::Launcher);
    let view = launcher_window(&desktop).test_view().id();
    // The close request reaches the launcher through its window's widget, which a frame builds.
    desktop.settle();
    desktop.request_close(view);
    assert!(!is_on_screen(&desktop));
    assert_eq!(launcher_window(&desktop).closes(), 0);
}

#[test]
fn a_dismissed_launcher_comes_back_on_the_librarys_grid_with_nothing_searched() {
    let mut desktop = desktop(LibraryPlace::Launcher);
    desktop.update_library(|library, cx| {
        library.search_for("tri", cx);
        library.show_category(Some(Category::Games), cx);
        library.show_page(LibraryPage::AppStore, cx);
    });
    dismiss(&mut desktop);
    summon(&mut desktop);
    assert!(is_on_screen(&desktop));
    desktop.read_library(|library, _| {
        assert_eq!(library.page(), &LibraryPage::Home);
        assert_eq!(library.search(), "");
        assert_eq!(library.category(), None, "every app, under no chip");
    });
}

#[test]
fn a_package_opened_with_waos_summons_the_launcher_with_the_question() {
    let mut desktop = desktop(LibraryPlace::Launcher);
    dismiss(&mut desktop);
    let package = desktop.package(
        TRIANGLE,
        "Triangle",
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    );
    desktop.update_library(|library, cx| library.open_files(vec![package], cx));
    desktop.run_until("the question", |desktop| {
        desktop.read_library(|library, _| matches!(library.question(), Some(Question::Install(_))))
    });
    assert!(is_on_screen(&desktop));
}

#[test]
fn waos_is_kept_in_the_dock_with_no_tray_icon_by_default() {
    let desktop = desktop(LibraryPlace::Launcher);
    assert_eq!(
        desktop.read_library(|library, app| library.kept_in_dock(app)),
        Some(true)
    );
    assert!(desktop.platform.tray.icons().is_empty());
}

#[test]
fn not_kept_in_the_dock_waos_has_a_tray_icon_whose_click_summons_the_launcher() {
    let mut desktop = desktop(LibraryPlace::Launcher);
    desktop.update_library(|library, cx| library.keep_in_dock(false, cx));
    let icons = desktop.platform.tray.icons();
    assert_eq!(icons.len(), 1, "WaOS's icon in the menu bar");
    assert_eq!(icons[0].tooltip.as_deref(), Some("WaOS"));
    dismiss(&mut desktop);
    assert!(!is_on_screen(&desktop));
    desktop.click_tray_icon(icons[0].id);
    assert!(is_on_screen(&desktop));
    desktop.update_library(|library, cx| library.keep_in_dock(true, cx));
    assert!(
        desktop.platform.tray.icons().is_empty(),
        "gone with the choice"
    );
}

/// The labels of the items of `menu`.
fn labels(menu: &[MenuEntry]) -> Vec<String> {
    menu.iter()
        .filter_map(|entry| match entry {
            MenuEntry::Item { item, .. } => Some(item.label.clone()),
            _ => None,
        })
        .collect()
}

/// The desktop of `system`, the launcher summoned at launch, WaOS not kept in the taskbar, so its
/// icon is in the tray, whose icons offer the menus `tray` leaves them.
fn in_the_tray(system: TargetPlatform, tray: fn(MockTrayIcons) -> MockTrayIcons) -> TestShell {
    let mut desktop = TestShell::start(Environment {
        system,
        tray,
        ..Environment::launcher(LibraryPlace::Launcher)
    });
    desktop.update_library(|library, cx| library.keep_in_dock(false, cx));
    desktop
}

/// On Linux the menu the desktop opens by itself at WaOS's tray icon has Quit WaOS.
#[test]
fn on_linux_waos_tray_icon_menu_has_quit_waos() {
    let desktop = in_the_tray(TargetPlatform::Linux, MockTrayIcons::without_menus_at_icon);
    let icons = desktop.platform.tray.icons();
    assert_eq!(labels(&icons[0].attached_menu), [words::QUIT_WAOS]);
}

/// On Windows a right click on WaOS's tray icon opens its menu at the icon, with Quit WaOS.
#[test]
fn on_windows_a_right_click_on_waos_tray_icon_opens_a_menu_with_quit_waos() {
    let mut desktop = in_the_tray(
        TargetPlatform::Windows,
        MockTrayIcons::without_attached_menus,
    );
    let icon = desktop.platform.tray.icons()[0].id;
    desktop.request_tray_icon_menu(icon);
    let opened = desktop.platform.tray.icons()[0].menus_opened.clone();
    assert_eq!(opened.len(), 1);
    assert_eq!(labels(&opened[0]), [words::QUIT_WAOS]);
}

/// On macOS WaOS's icon in the menu bar has no menu: its menu bar quits it.
#[test]
fn on_macos_waos_icon_in_the_menu_bar_has_no_menu() {
    let mut desktop = in_the_tray(TargetPlatform::MacOS, |tray| tray);
    let icon = desktop.platform.tray.icons()[0].id;
    desktop.request_tray_icon_menu(icon);
    let shown = &desktop.platform.tray.icons()[0];
    assert!(shown.attached_menu.is_empty() && shown.menus_opened.is_empty());
}
