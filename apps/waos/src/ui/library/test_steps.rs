//! Steps the library's tests take in the launcher and in a phone's window alike: showing the
//! library in either, installing a program, adding a source, and an app having been started.

use std::time::{Duration, SystemTime};

use waft::IntoWidget;
use waft::ui::{TargetPlatform, View as _, ViewId};
use waos_engine::AuditDay;
use waos_package::Category;

use super::LaidOutLibrary;
use crate::logic::command_line::LibraryPlace;
use crate::state::library::Listing;
use crate::state::library::test_desktop::LibraryDesktop;
use crate::state::phone_window::in_phone_window;
use crate::state::test_shell::{Environment, LibraryPlacement};

/// The desktop with the library in its launcher, shown.
pub(crate) fn in_launcher() -> (LibraryDesktop, ViewId) {
    in_launcher_of(TargetPlatform::MacOS)
}

/// The desktop of `system` with the library in its launcher, shown.
pub(crate) fn in_launcher_of(system: TargetPlatform) -> (LibraryDesktop, ViewId) {
    let desktop = LibraryDesktop::start(Environment {
        system,
        ..Environment::launcher(LibraryPlace::Launcher)
    });
    let view = desktop.windows()[0].test_view().id();
    (desktop, view)
}

/// macOS's desktop with the library in a window of a phone's size, as WaOS starts it for
/// `waos phone`.
pub(crate) fn library_in_a_phones_window() -> LibraryDesktop {
    LibraryDesktop::start(Environment {
        library: LibraryPlacement::InWindow(Box::new(|app, library, recordings| {
            let page = LaidOutLibrary {
                library: library.clone(),
                recordings: recordings.clone(),
                questions_here: true,
            };
            in_phone_window(app, page.into_widget())
        })),
        ..Environment::desktop()
    })
}

/// The desktop with the library in a window of a phone's size, and that window's view.
pub(crate) fn on_phone() -> (LibraryDesktop, ViewId) {
    let desktop = library_in_a_phones_window();
    let view = desktop.windows()[0].test_view().id();
    (desktop, view)
}

/// The program `id`, named `name`, at 1.0.0 and made of `component`, installed once the user says
/// so, its code ready.
pub(crate) fn installs(desktop: &mut LibraryDesktop, id: &str, name: &str, component: &[u8]) {
    let package = desktop.package(id, name, "1.0.0", component);
    installs_package(desktop, package);
}

/// Installs `id` named `name`, filed under `category`, with the PNG `icon` as its icon.
pub(crate) fn installs_showing(
    desktop: &mut LibraryDesktop,
    id: &str,
    name: &str,
    category: Option<Category>,
    icon: &[u8],
) {
    let package = desktop.package_showing(id, name, category, icon);
    installs_package(desktop, package);
}

fn installs_package(desktop: &mut LibraryDesktop, package: std::path::PathBuf) {
    desktop.update(|library, cx| library.open_files(vec![package], cx));
    desktop.update(|library, cx| library.answer(true, cx));
    desktop.settle_until_operations_end();
}

/// The source at `index` added, once its listing is read.
pub(crate) fn adds_source(desktop: &mut LibraryDesktop, index: &str) {
    desktop.update(|library, cx| library.add_source(index, cx));
    desktop.settle_until("the source's listing", |desktop| {
        desktop.read(|library| {
            library
                .sources()
                .iter()
                .all(|read| !matches!(read.listing, Listing::Reading))
        })
    });
}

/// The app `id` was started `starts` times yesterday, as the engine's record of it says.
pub(crate) fn started_yesterday(desktop: &mut LibraryDesktop, id: &str, starts: u32) {
    const DAY: u64 = 24 * 60 * 60;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs();
    let yesterday = SystemTime::UNIX_EPOCH + Duration::from_secs((now / DAY - 1) * DAY);
    let mut day = AuditDay::starting(yesterday);
    day.starts = starts;
    waos::testing::keep_day(&desktop.shell.waos, &id.parse().expect("an id"), &day);
    desktop.update(|library, cx| library.read_often_used(cx));
}
