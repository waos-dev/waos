//! The views the platform adds for WaOS on a phone that no running app asked for, each handled
//! by whose it is, as its initial data says (`WindowRestoration`): WaOS's own implicit view, as
//! Flutter calls the view an embedder makes without the app asking, which carries none and is
//! where the deck is, on Android the launcher's and on a desktop the window of a phone's size;
//! another of WaOS's own windows, which its own state answers for; an app's window that Android
//! restored from Recents or iPadOS restored at launch to a WaOS started afresh, which starts its
//! app again with that window as its first, or closes where no app is behind it, as an app's extra
//! window, which has no state behind it; or, once the deck is shown, another window carrying
//! nothing, which the user opened on an iPad as iPadOS's New Window does, and which closes, as
//! WaOS shows its one deck in its first window. A window WaOS closes so, which it does not use,
//! brings the deck's window forward, so the user lands in WaOS rather than where the system puts
//! them. A window a running app asked for is its windows' (`ViewWindows`). What is built in each
//! is `ui::every_window`'s. On Android, where the system keeps a window's card in Recents
//! after WaOS's process ended, the restored windows with no app behind them that an earlier run
//! left are removed as WaOS starts, rather than each closing only once the user picks its card.
//!
//! The invariant: each view is handled once, as it arrives, the views there at start before the
//! deck is built and every later one as Waft's binding tells its observers of it, after the
//! apps' windows heard of it, so a window an app asked for is known to be theirs.

use std::rc::Rc;

use waft::ui::ViewRef;
use waft::{App, Entity, WidgetsBinding, WidgetsBindingObserver};
use waos_package::ProgramId;
use waos_program_window::{WindowRestoration, WindowRole};

use super::ViewWindows;
use super::deck::tabs::Tabs;
use super::library::Library;

/// The app a window restored as `window` starts again with it as its first: its first window's,
/// naming an app WaOS could install; none for an extra window, which has no state behind it, or
/// one naming no app.
fn restored_app(window: &WindowRestoration) -> Option<ProgramId> {
    match window.role {
        WindowRole::First => window.program.parse().ok(),
        WindowRole::Extra => None,
    }
}

/// From now on each view the platform adds is handled by whose it is: WaOS's implicit view shows
/// the deck of `tabs`, `library` starts an app again in its restored first window, kept in
/// `windows`, and a restored window with no app behind it closes; the views added already are
/// handled now.
pub(crate) fn follow_added_views(
    app: &mut App,
    library: &Entity<Library>,
    tabs: &Entity<Tabs>,
    windows: &Entity<ViewWindows>,
) {
    let added = Rc::new(AddedViews {
        library: library.clone(),
        tabs: tabs.clone(),
        windows: windows.clone(),
    });
    for view in app.platform().views() {
        added.arrived(app, &view);
    }
    #[cfg(target_os = "android")]
    remove_restored_windows_with_no_app(app);
    WidgetsBinding::instance(app).add_observer(app, added);
}

/// Removes each restored window with no app behind it that an earlier run of WaOS left in
/// Android's Recents, as an app's extra window: its app ended with that run, so it would only
/// close once the user picked its card. An app's first window stays, which starts the app again
/// when picked.
#[cfg(target_os = "android")]
fn remove_restored_windows_with_no_app(app: &App) {
    let platform = app.platform();
    let Some(android) = platform.downcast_ref::<waft_embedder_android::AndroidPlatform>() else {
        return;
    };
    for window in android.restorable_windows() {
        let restored = window.initial_data().and_then(WindowRestoration::of);
        if restored.is_some_and(|restored| restored_app(&restored).is_none()) {
            tracing::info!(
                initial_data = window.initial_data(),
                "a restored window with no app behind it, which an earlier run left, is removed"
            );
            window.remove();
        }
    }
}

/// What handles each view the platform adds.
struct AddedViews {
    library: Entity<Library>,
    tabs: Entity<Tabs>,
    windows: Entity<ViewWindows>,
}

impl AddedViews {
    fn arrived(&self, app: &mut App, view: &ViewRef) {
        if self.windows.read(app).knows(view) {
            return;
        }
        let Some(data) = view.initial_data() else {
            self.deck_view_arrived(app, view);
            return;
        };
        // Another of WaOS's own windows, which its state answers for, unless it is an app's.
        let Some(restored) = WindowRestoration::of(&data) else {
            return;
        };
        tracing::info!(
            view = view.id().0,
            ?restored,
            "the platform restored an app's window"
        );
        match restored_app(&restored) {
            Some(id) => {
                let (view, windows) = (Rc::clone(view), self.windows.clone());
                self.library.update(app, |library, cx| {
                    library.open_restored(&id, view, &windows, cx);
                });
            }
            None => self.close_unused_window(app, view),
        }
    }

    /// A view carrying nothing arrived: WaOS's implicit view, which the deck is shown in; or, once
    /// the deck is shown, another window of WaOS's own, which WaOS does not use.
    fn deck_view_arrived(&self, app: &mut App, view: &ViewRef) {
        if self.tabs.read(app).is_shown() {
            tracing::info!(
                view = view.id().0,
                "another window of WaOS's own closes: the deck stays in its first"
            );
            self.close_unused_window(app, view);
            return;
        }
        tracing::info!(
            view = view.id().0,
            "the platform added WaOS's implicit view"
        );
        let view = Rc::clone(view);
        self.tabs.update(app, |tabs, _| tabs.shown_in(view));
    }

    /// Closes the window of `view`, which WaOS does not use, bringing the deck's window forward
    /// first, while the closing window is still in sight, as Android requires of an app that
    /// brings its own task forward.
    fn close_unused_window(&self, app: &App, view: &ViewRef) {
        self.tabs.read(app).bring_forward(app);
        if let Some(window) = view.window() {
            window.close();
        }
    }
}

impl WidgetsBindingObserver for AddedViews {
    fn did_add_view(&self, app: &mut App, view: &ViewRef) {
        self.arrived(app, view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restored_first_window_starts_its_app_again_and_any_other_restored_window_none() {
        let window = |role, program: &str| WindowRestoration {
            program: program.to_owned(),
            role,
        };
        assert_eq!(
            restored_app(&window(WindowRole::First, "dev.example.notes")),
            Some("dev.example.notes".parse().unwrap())
        );
        assert_eq!(
            restored_app(&window(WindowRole::Extra, "dev.example.notes")),
            None,
            "an extra window, which an earlier run left with no app behind it"
        );
        assert_eq!(
            restored_app(&window(WindowRole::First, "not an id")),
            None,
            "a window naming no app WaOS could install"
        );
    }
}
