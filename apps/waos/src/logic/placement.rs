//! View placement policy deciding whether an app opens in its own OS window or an embedded
//! tab inside the Deck shell.
//!
//! Invariant: an app's subsequent views follow the container its first view opened in until all
//! views of that app are closed, even if the user switches default container meanwhile.

use std::collections::HashMap;

/// Where a guest app's views are hosted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaunchContainer {
    /// Each guest view opens in its own native OS window (desktop & iPadOS default).
    #[default]
    Window,
    /// Each guest view opens as an embedded tab inside the Safari-style Deck (iOS & `--phone`).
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
    /// Creates a policy with an optional platform-forced container (`Some(Tab)` on iOS / `--phone`)
    /// and a user-selectable default container otherwise.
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

    pub fn android_multitask() -> Self {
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

    /// Updates the user's preferred container for future app launches (ignored when forced by OS).
    pub fn set_chosen(&mut self, container: LaunchContainer) {
        self.chosen = container;
    }

    /// Clears the locked container for `app_id` once all of its views have closed.
    pub fn release_app(&mut self, app_id: &str) {
        self.app_containers.remove(app_id);
    }
}

const TASK_TAG_PREFIX: &str = "waos:task:";

/// Metadata encoded into a native window/task's `initial_data` so Android can identify and
/// restore an app's primary Recents card after process death while pruning stale extra cards.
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
