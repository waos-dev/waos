//! View placement policy deciding whether an app opens in its own OS window or an embedded
//! tab inside the Deck shell, and what WaOS does with a view the platform adds without WaOS asking
//! for it in this run ([`ViewArrival`]).
//!
//! Where an app opens follows the deck's own view: in a window WaOS manages (desktop, Android task,
//! iPadOS `UIWindowScene`), apps may open in windows; in none (iPhone), every app opens in a tab,
//! as the platform makes no window on request there ([`PlacementPolicy::follow_deck_window`]).
//!
//! Invariant: an app's subsequent views follow the container its first view opened in until all
//! views of that app are closed, even if the user switches default container meanwhile.

use std::collections::HashMap;

/// Where a guest app's views are hosted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaunchContainer {
    /// Each guest view opens in its own native OS window (desktop, Android & iPadOS default).
    #[default]
    Window,
    /// Each guest view opens as an embedded tab inside the Safari-style Deck (iPhone & `--phone`).
    Tab,
}

/// Decides the [`LaunchContainer`] for each app's views while preserving per-app consistency.
#[derive(Clone, Debug)]
pub struct PlacementPolicy {
    system_container: Option<LaunchContainer>,
    chosen: LaunchContainer,
    app_containers: HashMap<String, LaunchContainer>,
}

impl PlacementPolicy {
    /// Creates a policy with an optional platform-forced container (`Some(Tab)` on iPhone /
    /// `--phone`) and a user-selectable default container otherwise.
    pub fn new(system_container: Option<LaunchContainer>, chosen: LaunchContainer) -> Self {
        Self {
            system_container,
            chosen,
            app_containers: HashMap::new(),
        }
    }

    pub fn desktop() -> Self {
        Self::new(None, LaunchContainer::Window)
    }

    /// Each app in a window of its own: an Android task, an iPadOS `UIWindowScene`.
    pub fn mobile_multitask() -> Self {
        Self::new(None, LaunchContainer::Window)
    }

    pub fn phone() -> Self {
        Self::new(Some(LaunchContainer::Tab), LaunchContainer::Tab)
    }

    pub fn effective_default(&self) -> LaunchContainer {
        self.system_container.unwrap_or(self.chosen)
    }

    /// Returns the container for `app_id`, locking it on first view until [`Self::release_app`].
    pub fn container_for(&mut self, app_id: &str) -> LaunchContainer {
        if let Some(&locked) = self.app_containers.get(app_id) {
            return locked;
        }
        let container = self.effective_default();
        self.app_containers.insert(app_id.to_owned(), container);
        container
    }

    /// Follows whether the deck's own view is in a window WaOS manages (`View::window().is_some()`):
    /// where it is not, as on an iPhone, the platform makes no window on request, so every app
    /// opens in a tab; where it is, apps open in the chosen container.
    pub fn follow_deck_window(&mut self, deck_in_window: bool) {
        self.system_container = (!deck_in_window).then_some(LaunchContainer::Tab);
    }

    /// What WaOS does with `restored`, an app's window the system restored to a WaOS started
    /// afresh (Android Recents, iPadOS scene restoration), where `app_runs` says whether the app
    /// has views or a window waiting already.
    pub fn restored_window(&self, restored: &WindowRestoration, app_runs: bool) -> RestoredWindow {
        if !restored.is_primary {
            return RestoredWindow::Close;
        }
        if app_runs || self.effective_default() == LaunchContainer::Tab {
            return RestoredWindow::CloseAndOpen;
        }
        RestoredWindow::Reopen
    }

    /// Updates the user's preferred container for future app launches (ignored when forced by OS).
    pub fn set_chosen(&mut self, container: LaunchContainer) {
        self.chosen = container;
    }

    /// Clears the locked container for `app_id` once all of its views have closed.
    pub fn release_app(&mut self, app_id: &str) {
        self.app_containers.remove(app_id);
    }
}

/// What WaOS does with an app's window the system restored (`PlacementPolicy::restored_window`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoredWindow {
    /// The app starts again, its first view in the restored window.
    Reopen,
    /// The window closes and the app opens as any app opens: in a tab, or brought forward where it
    /// runs.
    CloseAndOpen,
    /// The window closes: an app's extra window, which has no state behind it.
    Close,
}

/// Initial data of the deck's view where WaOS asks for it (desktop `--phone`).
pub const DECK_VIEW_TAG: &str = "waos:deck";

/// Whether the deck shell runs, and whether its view is bound yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckHost {
    /// No deck: desktop launcher or direct mode.
    Absent,
    /// The deck runs; its view has not arrived.
    Unbound,
    /// The deck is shown in its view.
    Bound,
}

/// What a view added to WaOS is, by what it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewArrival {
    /// The deck's view: tagged [`DECK_VIEW_TAG`], or the implicit view while no deck is shown.
    Deck,
    /// A view WaOS asked for in this run.
    Requested,
    /// A view carrying nothing once the deck is shown: another window of WaOS's own, as iPadOS's
    /// New Window opens, which WaOS does not use.
    UnusedWaosWindow,
    /// An app's window the system restored ([`WindowRestoration`]).
    RestoredApp(WindowRestoration),
    /// Anything else: the launcher's window, a prompt's.
    Other,
}

impl ViewArrival {
    /// Classifies a view carrying `initial_data`, `requested` in this run, with the deck `deck`.
    pub fn classify(initial_data: Option<&str>, requested: bool, deck: DeckHost) -> Self {
        if deck != DeckHost::Absent && initial_data == Some(DECK_VIEW_TAG) {
            return Self::Deck;
        }
        if requested {
            return Self::Requested;
        }
        match (initial_data, deck) {
            (None, DeckHost::Unbound) => Self::Deck,
            (None, DeckHost::Bound) => Self::UnusedWaosWindow,
            (None, DeckHost::Absent) => Self::Other,
            (Some(tag), _) => WindowRestoration::parse(tag).map_or(Self::Other, Self::RestoredApp),
        }
    }
}

const TASK_TAG_PREFIX: &str = "waos:task:";

/// Metadata encoded into a native window/task's `initial_data` so Android (Recents card) and
/// iPadOS (scene session) can identify and restore an app's primary window after process death
/// while closing stale extra windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRestoration {
    pub app_id: String,
    pub is_primary: bool,
}

impl WindowRestoration {
    pub fn encode(app_id: &str, is_primary: bool) -> String {
        let role = if is_primary { "first" } else { "extra" };
        format!("{TASK_TAG_PREFIX}{app_id}:{role}")
    }

    pub fn parse(tag: &str) -> Option<Self> {
        let rest = tag.strip_prefix(TASK_TAG_PREFIX)?;
        let (app_id, role) = rest.rsplit_once(':')?;
        if app_id.is_empty() {
            return None;
        }
        let is_primary = match role {
            "first" => true,
            "extra" => false,
            _ => return None,
        };
        Some(Self {
            app_id: app_id.to_owned(),
            is_primary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_subsequent_views_follow_first_container_until_released() {
        let mut policy = PlacementPolicy::desktop();
        assert_eq!(policy.container_for("zed"), LaunchContainer::Window);

        policy.set_chosen(LaunchContainer::Tab);
        assert_eq!(
            policy.container_for("zed"),
            LaunchContainer::Window,
            "running app keeps its first container"
        );
        assert_eq!(policy.container_for("notes"), LaunchContainer::Tab);

        policy.release_app("zed");
        assert_eq!(policy.container_for("zed"), LaunchContainer::Tab);
    }

    #[test]
    fn phone_policy_always_forces_tabs() {
        let mut policy = PlacementPolicy::phone();
        policy.set_chosen(LaunchContainer::Window);
        assert_eq!(policy.container_for("zed"), LaunchContainer::Tab);
    }

    #[test]
    fn window_restoration_roundtrips_first_and_extra_roles() {
        let first = WindowRestoration::encode("zed", true);
        assert_eq!(
            WindowRestoration::parse(&first),
            Some(WindowRestoration {
                app_id: "zed".to_owned(),
                is_primary: true,
            })
        );

        let extra = WindowRestoration::encode("dev.example.notes", false);
        assert_eq!(
            WindowRestoration::parse(&extra),
            Some(WindowRestoration {
                app_id: "dev.example.notes".to_owned(),
                is_primary: false,
            })
        );

        assert_eq!(WindowRestoration::parse("waos:deck"), None);
        assert_eq!(WindowRestoration::parse("waos:task::first"), None);
        assert_eq!(WindowRestoration::parse("waos:task:zed:unknown"), None);
    }
}
