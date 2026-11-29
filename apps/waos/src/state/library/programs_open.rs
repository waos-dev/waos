//! Where the programs the user opens show, as the library's settings choose it: on Android each a
//! task of its own by default, or inside WaOS in the deck's tabs, the choice kept in WaOS's
//! preferences and holding for programs opened after it, which the shell's places follow
//! (`logic::program_places`). And a program's first window that Android brings back from Recents
//! after the process died: the program starts again, its first view in that window.
//!
//! The invariant: what the user chose is kept in WaOS's preferences before it holds
//! (`logic::preferences`), so a WaOS started again opens programs as the user last saw it do.

use waft::ui::ViewRef;
use waft::{Context, Entity};
use waos::{OpenConfiguration, OpenedFor};
use waos_engine::AppInstance;
use waos_package::ProgramId;

use super::{Library, WantsToBeSeen};
use crate::logic::program_places::ProgramsOpen;
use crate::state::ViewWindows;

impl Library {
    /// Whether programs opened from now on show inside WaOS, in the deck's tabs; none where WaOS
    /// offers no choice.
    pub(crate) fn programs_inside_waos(&self) -> Option<bool> {
        if self.places.programs_open() != ProgramsOpen::AsChosen {
            return None;
        }
        let preferences = self.preferences.as_ref()?;
        Some(preferences.chosen().programs_inside_waos)
    }

    /// Programs opened from now on show inside WaOS, or each as a task of its own, as `inside`
    /// says, kept in WaOS's preferences, then followed by the shell's places; where it cannot be
    /// kept, nothing changes, and that is the library's problem. Nothing changes where WaOS
    /// offers no choice.
    pub(crate) fn show_programs_inside_waos(&mut self, inside: bool, cx: &mut Context<Library>) {
        if self.places.programs_open() == ProgramsOpen::AsChosen {
            self.choose_preferences(|chosen| chosen.programs_inside_waos = inside, cx);
            if let Some(inside) = self.programs_inside_waos() {
                self.places.choose_inside_waos(inside);
            }
            self.match_shortcuts(cx);
        }
    }

    /// Starts the installed program `id` again with `view`, its first window, which the platform
    /// brought back to a WaOS started afresh, as Android does a card from Recents: the window waits
    /// in `windows` for the program's first view, however long that takes. Where the program
    /// runs already, the window closes and the running program comes forward. One no longer
    /// installed, as a tap on a removed program's home-screen icon asks for before WaOS disabled
    /// it, closes the window, brings WaOS's own forward to say so, and disables the icon.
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
        let face = self.face_of(id);
        windows.update(cx, |windows, _| {
            windows.adopt_window(view, id.as_str(), &face)
        });
        self.places.first_in_given_window(id.as_str());
        self.add_recent(id, cx);
        let opening = self.open_now(id, OpenConfiguration::new(OpenedFor::User));
        let (name, windows) = (id.as_str().to_owned(), windows.clone());
        self.work_then(
            opening,
            move |library, started, cx| match started {
                Ok(opened) => windows.update(cx, |windows, cx| {
                    windows.prepared_started(opened.instance().clone(), cx);
                }),
                Err(error) => {
                    windows.update(cx, |windows, _| windows.prepared_unused(&name));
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
