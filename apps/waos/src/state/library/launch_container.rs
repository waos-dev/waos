//! The container the apps the user opens show in, as the library's settings choose it: on Android
//! a window, each a task of its own, by default, or a tab of the deck, the choice kept in WaOS's
//! preferences ([`CHOSEN_CONTAINER`]) and holding for apps opened after it, which the shell's placement policy follows
//! (`logic::window_manager`). And an app's restored window, its first, which Android restores
//! from Recents after the process died and iPadOS at launch: where apps open in windows, the app
//! starts again, its first view in that window; where they open in tabs, the window closes and the
//! app opens in tabs.
//!
//! The invariants: what the user chose is kept in WaOS's preferences before it holds
//! (`logic::preferences`), so a WaOS started again opens apps as the user last saw it do; and the
//! choice decides where all of an app's windows go, so a restored window is kept only where apps
//! open in windows, and an app is never split between a window and tabs.

use waft::ui::ViewRef;
use waft::{App, Context, Entity};
use waos::{OpenConfiguration, OpenedFor};
use waos_engine::AppInstance;
use waos_package::ProgramId;

use super::{Library, WantsToBeSeen};
use crate::logic::preferences::Preference;
use crate::logic::window_manager::LaunchContainer;
use crate::state::ViewWindows;

/// The container apps open in where the user chooses: a window, each a task of its own, until
/// they choose otherwise.
pub(crate) const CHOSEN_CONTAINER: Preference<LaunchContainer> = Preference {
    key: "chosen_container",
    default: LaunchContainer::Window,
};

impl Library {
    /// The container the user chose for apps opened from now on; none where WaOS offers no
    /// choice.
    pub(crate) fn chosen_container(&self, app: &App) -> Option<LaunchContainer> {
        if self.policy.system_container().is_some() {
            return None;
        }
        Some(self.preferences.read(app).get(&CHOSEN_CONTAINER))
    }

    /// Apps opened from now on open in `container`, kept in WaOS's preferences, then followed by
    /// the shell's placement policy; where it cannot be kept, nothing changes, and that is the
    /// library's problem. Nothing changes where WaOS offers no choice.
    pub(crate) fn choose_container(
        &mut self,
        container: LaunchContainer,
        cx: &mut Context<Library>,
    ) {
        if self.policy.system_container().is_none() {
            self.choose(&CHOSEN_CONTAINER, container, cx);
            if let Some(container) = self.chosen_container(cx) {
                self.policy.choose_container(container);
            }
            self.match_shortcuts(cx);
        }
    }

    /// Starts the installed program `id` again with `view`, its restored window, which the platform
    /// restored to a WaOS started afresh, as Android does a card from Recents: where apps open in
    /// windows, the window waits in `windows` for the program's first view, however long that
    /// takes; where they open in tabs, the window closes and the program opens in tabs, WaOS's own
    /// brought forward. Where the program runs already, the window closes and the running program
    /// comes forward. One no longer installed, as a tap on a removed program's home-screen icon
    /// asks for before WaOS disabled it, closes the window, brings WaOS's own forward to say so,
    /// and disables the icon.
    pub(crate) fn open_restored(
        &mut self,
        id: &ProgramId,
        view: ViewRef,
        windows: &Entity<ViewWindows>,
        cx: &mut Context<Library>,
    ) {
        if self.installed_now(id).is_none() {
            close_window_of(&view);
            // Brought forward while the window is in sight, which Android requires of an app.
            cx.emit(WantsToBeSeen);
            self.match_shortcuts(cx);
            return self.failed(
                format!("{id} is not installed, or its files cannot be read"),
                cx,
            );
        }
        if self.is_running(id) {
            close_window_of(&view);
            let name = id.as_str().to_owned();
            windows.update(cx, |windows, _| {
                windows.bring_forward(|running: &AppInstance| running.name() == name);
            });
            return;
        }
        if self.policy.container() == LaunchContainer::Tab {
            close_window_of(&view);
            // Brought forward while the window is in sight, which Android requires of an app.
            cx.emit(WantsToBeSeen);
            return self.open(id, cx);
        }
        let face = self.face_of(id);
        windows.update(cx, |windows, _| {
            windows.add_restored(view, id.as_str(), &face)
        });
        self.add_recent(id, cx);
        let opening = self.open_now(id, OpenConfiguration::new(OpenedFor::User));
        let (name, windows) = (id.as_str().to_owned(), windows.clone());
        self.work_then(
            opening,
            move |library, started, cx| match started {
                Ok(opened) => windows.update(cx, |windows, cx| {
                    windows.restored_started(opened.instance().clone(), cx);
                }),
                Err(error) => {
                    windows.update(cx, |windows, _| windows.close_restored(&name));
                    library.failed(format!("{error:#}"), cx);
                }
            },
            cx,
        );
    }
}

/// Closes the window `view` is in, where it is in one.
fn close_window_of(view: &ViewRef) {
    if let Some(window) = view.window() {
        window.close();
    }
}
