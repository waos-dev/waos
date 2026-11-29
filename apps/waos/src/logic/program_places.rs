//! Where each app's views go, which is the shell's alone: an app's first view where apps open on
//! this system, as the user chose where there is a choice (in windows on a desktop, in the deck's
//! tabs where nothing else can show an app, as `waos phone`'s window, and on Android in tabs or
//! each a task of its own), and each of its later views where its first went (`AppPlaces`). A
//! view for a tab goes to the deck on the main thread, which opens a tab for it, each tab a window
//! (`state::deck`); any other goes to the windows, WaOS's own (`placement`) or, on macOS, its
//! app's. A window the system gives back for an app, as Android does a card from Recents, takes
//! the app's next first view.
//!
//! The invariant: a request taken for a tab is on its way to the main thread, which answers it
//! once, so every `Ok` is followed by one answer; and an app's views go where its first went for
//! as long as it runs, whatever the user chooses meanwhile.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use waos_engine::bindings::wasdk::platform::views::ViewError;
use waos_engine::{AppInstance, ViewPlacement, ViewRequest};

/// Where an app's views go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppPlace {
    /// In tabs of the deck, each view a tab of its own.
    Tab,
    /// In windows, made at its request: a desktop's, or a task each on Android.
    Windows,
}

/// Where the apps the user opens go on this system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgramsOpen {
    /// In windows each app asks for, as on a desktop.
    InWindows,
    /// In the deck's tabs, where nothing else can show an app.
    InTabs,
    /// Where the user chose, as WaOS's preferences say: each in windows of its own, a task each on
    /// Android, or inside WaOS in the deck's tabs.
    AsChosen,
}

/// Where each app's views go, from the engine's threads and the main thread alike. Clones are the
/// same.
#[derive(Clone)]
pub(crate) struct AppPlaces {
    shared: Arc<Shared>,
}

struct Shared {
    programs_open: ProgramsOpen,
    /// Whether apps opened from now on show inside WaOS, where the user has the choice: set as
    /// the library's settings keep what the user chose.
    inside_waos: AtomicBool,
    placed: Mutex<Placed>,
}

/// Where each app's views went, by the name it runs as.
#[derive(Default)]
struct Placed {
    /// Where each app's first view went, which its later views follow.
    first: HashMap<String, AppPlace>,
    /// The apps whose next first view goes to the windows, a window the system gave back waiting
    /// for it there.
    in_given_window: HashSet<String>,
}

impl AppPlaces {
    /// The places of apps opened as `programs_open` says, inside WaOS where the user chose so as
    /// `inside_waos` says.
    pub(crate) fn new(programs_open: ProgramsOpen, inside_waos: bool) -> AppPlaces {
        AppPlaces {
            shared: Arc::new(Shared {
                programs_open,
                inside_waos: AtomicBool::new(inside_waos),
                placed: Mutex::default(),
            }),
        }
    }

    /// Where apps open on this system.
    pub(crate) fn programs_open(&self) -> ProgramsOpen {
        self.shared.programs_open
    }

    /// Whether the first view of an app goes to a tab: where apps open in tabs, or inside WaOS as
    /// the user chose.
    pub(crate) fn open_in_tabs(&self) -> bool {
        match self.shared.programs_open {
            ProgramsOpen::InWindows => false,
            ProgramsOpen::InTabs => true,
            ProgramsOpen::AsChosen => self.shared.inside_waos.load(Ordering::SeqCst),
        }
    }

    /// Apps opened from now on show inside WaOS, or not, as the user chose and WaOS's
    /// preferences keep; nothing where there is no choice.
    pub(crate) fn choose_inside_waos(&self, inside: bool) {
        self.shared.inside_waos.store(inside, Ordering::SeqCst);
    }

    /// The next first view of the app running as `name` goes to the windows, where a window the
    /// system gave back for it waits.
    pub(crate) fn first_in_given_window(&self, name: &str) {
        self.placed().in_given_window.insert(name.to_owned());
    }

    /// Where a view the app running as `name` asks for goes: its `first`, where its next first
    /// view goes, noted; a later one where its first went.
    pub(crate) fn place_of_view(&self, name: &str, first: bool) -> AppPlace {
        let mut placed = self.placed();
        if !first && let Some(place) = placed.first.get(name) {
            return *place;
        }
        let place = if placed.in_given_window.remove(name) || !self.open_in_tabs() {
            AppPlace::Windows
        } else {
            AppPlace::Tab
        };
        placed.first.insert(name.to_owned(), place);
        place
    }

    /// Where the apps' views went, for a moment: never held across an await.
    fn placed(&self) -> std::sync::MutexGuard<'_, Placed> {
        // Every change leaves the maps whole, so one that panicked leaves nothing half-changed.
        self.shared
            .placed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// One request of an app in the deck, for a tab of its own, on its way to the main thread.
pub(crate) struct TabRequest {
    pub(crate) program: AppInstance,
    pub(crate) request: ViewRequest,
}

/// The placement in the deck's tabs, as the engine reaches it: every request goes to the main
/// thread.
#[derive(Clone)]
pub(crate) struct TabsOnRequest(UnboundedSender<TabRequest>);

impl TabsOnRequest {
    /// The placement, and where its requests arrive on the main thread; a WaOS with no deck drops
    /// the receiver, and a request is refused.
    pub(crate) fn new() -> (TabsOnRequest, UnboundedReceiver<TabRequest>) {
        let (requests, arriving) = mpsc::unbounded();
        (TabsOnRequest(requests), arriving)
    }
}

impl ViewPlacement for TabsOnRequest {
    fn view_requested(&self, program: &AppInstance, request: ViewRequest) -> Result<(), ViewError> {
        let program = program.clone();
        let name = program.name().to_owned();
        match self.0.unbounded_send(TabRequest { program, request }) {
            Ok(()) => {
                tracing::info!(program = name, "a tab was asked for");
                Ok(())
            }
            Err(_) => Err(ViewError::Unsupported),
        }
    }
}

/// The engine's placement: each view an app asks for handed to `tabs` or to `windows`, where
/// `places` says.
pub(crate) struct TabsOrWindows {
    pub(crate) places: AppPlaces,
    pub(crate) tabs: TabsOnRequest,
    pub(crate) windows: Box<dyn ViewPlacement>,
}

impl ViewPlacement for TabsOrWindows {
    fn view_requested(&self, program: &AppInstance, request: ViewRequest) -> Result<(), ViewError> {
        let first = program.views().is_empty();
        match self.places.place_of_view(program.name(), first) {
            AppPlace::Tab => self.tabs.view_requested(program, request),
            AppPlace::Windows => self.windows.view_requested(program, request),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES: &str = "dev.example.notes";

    #[test]
    fn a_desktops_apps_open_in_windows_and_a_phone_windows_in_tabs_whatever_is_chosen() {
        let desktop = AppPlaces::new(ProgramsOpen::InWindows, true);
        let phone_window = AppPlaces::new(ProgramsOpen::InTabs, false);

        assert_eq!(desktop.place_of_view(NOTES, true), AppPlace::Windows);
        assert_eq!(phone_window.place_of_view(NOTES, true), AppPlace::Tab);
    }

    #[test]
    fn where_the_user_chooses_an_apps_first_view_goes_as_chosen_and_its_later_ones_follow_it() {
        let android = AppPlaces::new(ProgramsOpen::AsChosen, false);
        assert_eq!(android.place_of_view(NOTES, true), AppPlace::Windows);

        android.choose_inside_waos(true);

        assert_eq!(
            android.place_of_view(NOTES, false),
            AppPlace::Windows,
            "a running app stays where it shows"
        );
        assert_eq!(
            android.place_of_view(NOTES, true),
            AppPlace::Tab,
            "opened again from nothing, as chosen now"
        );
    }

    #[test]
    fn a_window_the_system_gave_back_takes_the_apps_next_first_view() {
        let android = AppPlaces::new(ProgramsOpen::AsChosen, true);

        android.first_in_given_window(NOTES);

        assert_eq!(android.place_of_view(NOTES, true), AppPlace::Windows);
        assert_eq!(android.place_of_view(NOTES, false), AppPlace::Windows);
        assert_eq!(
            android.place_of_view(NOTES, true),
            AppPlace::Tab,
            "once only"
        );
    }
}
