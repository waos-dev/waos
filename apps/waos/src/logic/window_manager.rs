//! The window manager: where each app's views go, which is the shell's alone ([`WindowManager`]).
//! An app's first view goes to the launch container apps open in on this system, Chromium's name
//! for it ([`LaunchContainer`]): a window on a desktop, a tab of the deck where nothing else can
//! show an app, as in `waos phone`'s window, and on Android the one the user chose, a tab or a
//! task of its own; each of its later views goes where its first went ([`PlacementPolicy`]). A
//! view for a tab goes to the deck on the main thread, which opens a tab for it, each tab a window
//! (`state::deck`); any other goes to the windows, WaOS's own (`placement`) or, on macOS, its
//! app's. A task Android restores from Recents hands WaOS its first window, which takes the app's
//! next first view.
//!
//! The invariant: a request taken for a tab is on its way to the main thread, which answers it
//! once, so every `Ok` is followed by one answer; and an app's views go where its first went for
//! as long as it runs, whatever the user chooses meanwhile.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use serde::{Deserialize, Serialize};
use waos_engine::bindings::wasdk::platform::views::ViewError;
use waos_engine::{AppInstance, ViewPlacement, ViewRequest};

/// What an app's views open in, as Chromium's `apps::LaunchContainer` says it; the user's choice
/// of it is Chrome's "Open as window".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LaunchContainer {
    /// A window of its own for each view it asks for: a desktop's, or a task each on Android. What
    /// the user has chosen until they choose otherwise.
    #[default]
    Window,
    /// A tab of the deck for each view.
    Tab,
}

impl LaunchContainer {
    /// A tab where `tab` says, a window otherwise: what a switch for tabs chooses.
    pub(crate) fn tab_if(tab: bool) -> LaunchContainer {
        if tab {
            LaunchContainer::Tab
        } else {
            LaunchContainer::Window
        }
    }
}

/// Where each app's views go, from the engine's threads and the main thread alike: its first view
/// to the container apps open in now, its later views where its first went. Clones are the same.
#[derive(Clone)]
pub(crate) struct PlacementPolicy {
    shared: Arc<Shared>,
}

struct Shared {
    /// The container every app opens in on this system; none where the user chooses.
    fixed: Option<LaunchContainer>,
    /// The container the user chose, which apps opened from now on open in where the user
    /// chooses: set as the library's preferences keep it.
    chosen: Mutex<LaunchContainer>,
    placements: Mutex<Placements>,
}

/// Where each app's views went, by the name it runs as.
#[derive(Default)]
struct Placements {
    /// The container each app's first view went to, which its later views follow.
    first_views: HashMap<String, LaunchContainer>,
    /// The apps whose task Android restored from Recents, whose first window takes the app's next
    /// first view.
    restored_tasks: HashSet<String>,
}

impl PlacementPolicy {
    /// Apps open in `fixed` on this system, or, where it is none, in the container the user
    /// chose, `chosen` until they choose again.
    pub(crate) fn new(fixed: Option<LaunchContainer>, chosen: LaunchContainer) -> PlacementPolicy {
        PlacementPolicy {
            shared: Arc::new(Shared {
                fixed,
                chosen: Mutex::new(chosen),
                placements: Mutex::default(),
            }),
        }
    }

    /// The container every app opens in on this system; none where the user chooses.
    pub(crate) fn fixed(&self) -> Option<LaunchContainer> {
        self.shared.fixed
    }

    /// Whether the user chooses the container apps open in.
    pub(crate) fn user_chooses(&self) -> bool {
        self.shared.fixed.is_none()
    }

    /// The container an app's first view goes to now: this system's, or the user's choice.
    pub(crate) fn container(&self) -> LaunchContainer {
        self.shared.fixed.unwrap_or(*locked(&self.shared.chosen))
    }

    /// Apps opened from now on open in `container`, as the user chose and WaOS's preferences
    /// keep; nothing where there is no choice.
    pub(crate) fn choose_container(&self, container: LaunchContainer) {
        *locked(&self.shared.chosen) = container;
    }

    /// Android restored the task of the app running as `name` from Recents, handing WaOS its first
    /// window: the app's next first view goes there, to the windows.
    pub(crate) fn task_restored(&self, name: &str) {
        locked(&self.shared.placements)
            .restored_tasks
            .insert(name.to_owned());
    }

    /// The container a view the app running as `name` asks for goes to: its `first`, where its
    /// next first view goes, noted; a later one where its first went.
    pub(crate) fn container_of_view(&self, name: &str, first: bool) -> LaunchContainer {
        let mut placements = locked(&self.shared.placements);
        if !first && let Some(container) = placements.first_views.get(name) {
            return *container;
        }
        let container = if placements.restored_tasks.remove(name) {
            LaunchContainer::Window
        } else {
            self.container()
        };
        placements.first_views.insert(name.to_owned(), container);
        container
    }
}

/// What `mutex` holds, for a moment: never held across an await. Every change leaves it whole, so
/// one that panicked leaves nothing half-changed.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

/// The window manager the engine is handed: each view an app asks for goes to `tabs` or to
/// `windows`, as `policy` says.
pub(crate) struct WindowManager {
    pub(crate) policy: PlacementPolicy,
    pub(crate) tabs: TabsOnRequest,
    pub(crate) windows: Box<dyn ViewPlacement>,
}

impl ViewPlacement for WindowManager {
    fn view_requested(&self, program: &AppInstance, request: ViewRequest) -> Result<(), ViewError> {
        let first = program.views().is_empty();
        match self.policy.container_of_view(program.name(), first) {
            LaunchContainer::Tab => self.tabs.view_requested(program, request),
            LaunchContainer::Window => self.windows.view_requested(program, request),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LaunchContainer::{Tab, Window};

    const NOTES: &str = "dev.example.notes";

    #[test]
    fn a_desktops_apps_open_in_windows_and_a_phone_windows_in_tabs_whatever_is_chosen() {
        let desktop = PlacementPolicy::new(Some(Window), Tab);
        let phone_window = PlacementPolicy::new(Some(Tab), Window);

        assert_eq!(desktop.container_of_view(NOTES, true), Window);
        assert_eq!(phone_window.container_of_view(NOTES, true), Tab);
    }

    #[test]
    fn where_the_user_chooses_an_apps_first_view_goes_as_chosen_and_its_later_ones_follow_it() {
        let android = PlacementPolicy::new(None, Window);
        assert_eq!(android.container_of_view(NOTES, true), Window);

        android.choose_container(Tab);

        assert_eq!(
            android.container_of_view(NOTES, false),
            Window,
            "a running app stays where it shows"
        );
        assert_eq!(
            android.container_of_view(NOTES, true),
            Tab,
            "opened again from nothing, as chosen now"
        );
    }

    #[test]
    fn a_restored_tasks_window_takes_the_apps_next_first_view() {
        let android = PlacementPolicy::new(None, Tab);

        android.task_restored(NOTES);

        assert_eq!(android.container_of_view(NOTES, true), Window);
        assert_eq!(android.container_of_view(NOTES, false), Window);
        assert_eq!(android.container_of_view(NOTES, true), Tab, "once only");
    }
}
