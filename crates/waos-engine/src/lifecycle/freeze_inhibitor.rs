//! What prevents an app's freeze: each part of the engine that knows the app must keep running
//! takes a [`FreezeInhibitor`] for as long as that is true, and lets go of it after. The name is
//! the systems' own for this, as systemd-logind's inhibitor locks and Wayland's idle inhibitor.
//!
//! The lifecycle keeps them (`Inhibitors`) and reads them in its one rule (`execution_state`), and
//! reports them to whoever decides the app's freeze ([`FreezeInhibitors`]). The part that takes
//! one knows nothing of freezing beyond this: when a sound is audible is the audio's to know, and
//! what a freeze is, is not.
//!
//! The invariant: an inhibitor counts from the moment it is taken until it is dropped, and every
//! one taken is dropped, since letting go is its `Drop`.

use std::time::{Duration, Instant};

use super::Lifecycle;

/// What an app is doing that prevents its freeze.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreezeInhibitorKind {
    /// It plays sound that is audible.
    AudioPlayback,
    /// It records sound.
    AudioCapture,
    /// It runs a camera.
    CameraCapture,
    /// It has a request yet to answer: to end, to close a view, for clipboard data it promised,
    /// an event on its menus or tray icons, files or links to open, a call of a service
    /// extension.
    PendingRequest,
}

/// Prevents an app's freeze until dropped.
pub(crate) struct FreezeInhibitor {
    kind: FreezeInhibitorKind,
    lifecycle: Lifecycle,
}

impl FreezeInhibitor {
    /// An inhibitor the lifecycle has counted already.
    pub(super) fn counted(kind: FreezeInhibitorKind, lifecycle: Lifecycle) -> FreezeInhibitor {
        FreezeInhibitor { kind, lifecycle }
    }
}

impl Drop for FreezeInhibitor {
    fn drop(&mut self) {
        self.lifecycle.freeze_inhibitor_dropped(self.kind);
    }
}

/// What keeps an app running now, as whoever decides its freeze reads it: each inhibitor taken,
/// and how long ago the last one went, by the engine's clock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FreezeInhibitors {
    /// Each inhibitor taken now: one for each thing that keeps the app running.
    pub taken: Vec<FreezeInhibitorKind>,
    /// How long ago the last one went, for an app that has none now and had one.
    pub since_last_dropped: Option<Duration>,
}

impl FreezeInhibitors {
    /// Whether nothing keeps the app running now.
    pub fn is_empty(&self) -> bool {
        self.taken.is_empty()
    }
}

/// The inhibitors an app has now, and when the last of them went.
#[derive(Default)]
pub(super) struct Inhibitors {
    taken: Vec<FreezeInhibitorKind>,
    /// When the app last had one and then none: what a freeze's delay runs from, so an app that
    /// falls silent between two sounds is not frozen in the gap.
    last_dropped: Option<Instant>,
}

impl Inhibitors {
    pub(super) fn add(&mut self, kind: FreezeInhibitorKind) {
        self.taken.push(kind);
    }

    /// One of `kind` was dropped, at `now`.
    pub(super) fn remove(&mut self, kind: FreezeInhibitorKind, now: Instant) {
        let taken = self.taken.iter().position(|taken| *taken == kind);
        self.taken
            .swap_remove(taken.expect("an inhibitor dropped was taken"));
        if self.taken.is_empty() {
            self.last_dropped = Some(now);
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.taken.is_empty()
    }

    /// What they are at `now`, as whoever decides the app's freeze reads them.
    pub(super) fn at(&self, now: Instant) -> FreezeInhibitors {
        FreezeInhibitors {
            taken: self.taken.clone(),
            since_last_dropped: (self.last_dropped)
                .map(|dropped| now.saturating_duration_since(dropped)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_inhibited_until_every_one_it_took_is_dropped() {
        let mut inhibitors = Inhibitors::default();
        let now = Instant::now();
        assert!(inhibitors.is_empty());
        inhibitors.add(FreezeInhibitorKind::AudioPlayback);
        inhibitors.add(FreezeInhibitorKind::AudioPlayback);
        inhibitors.add(FreezeInhibitorKind::PendingRequest);
        inhibitors.remove(FreezeInhibitorKind::AudioPlayback, now);
        inhibitors.remove(FreezeInhibitorKind::PendingRequest, now);
        assert!(!inhibitors.is_empty());
        assert_eq!(
            inhibitors.at(now).since_last_dropped,
            None,
            "it still has one"
        );
        inhibitors.remove(FreezeInhibitorKind::AudioPlayback, now);
        assert!(inhibitors.is_empty());
    }

    #[test]
    fn when_the_last_one_went_is_kept() {
        let mut inhibitors = Inhibitors::default();
        let now = Instant::now();
        inhibitors.add(FreezeInhibitorKind::CameraCapture);
        inhibitors.remove(FreezeInhibitorKind::CameraCapture, now);
        let a_second = Duration::from_secs(1);
        assert_eq!(
            inhibitors.at(now + a_second).since_last_dropped,
            Some(a_second)
        );
        let later = now + a_second;
        inhibitors.add(FreezeInhibitorKind::AudioCapture);
        assert_eq!(
            inhibitors.at(later).taken,
            [FreezeInhibitorKind::AudioCapture]
        );
        inhibitors.remove(FreezeInhibitorKind::AudioCapture, later);
        assert_eq!(
            inhibitors.at(later).since_last_dropped,
            Some(Duration::ZERO)
        );
    }
}
