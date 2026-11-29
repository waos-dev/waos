//! What an app is doing that keeps it running, so it is not frozen meanwhile ([`Work`]): sound it
//! plays, sound it records, a camera, a request it has yet to answer. Each part of the engine that
//! knows the app must keep running starts the work for as long as that is true, and holds a
//! [`WorkGuard`], which ends the work as it is dropped.
//!
//! The lifecycle keeps the work going on (`OngoingWork`), reads it in its one rule
//! (`execution_state`), and reports it to whoever decides the app's freeze ([`AppWork`]). The
//! part that starts it knows nothing of freezing beyond this: when a sound is audible is the
//! audio's to know, and what a freeze is, is not.
//!
//! The invariant: a piece of work counts from the moment it starts until its guard is dropped,
//! and every guard is dropped, since ending the work is its `Drop`.

use std::time::{Duration, Instant};

use super::Lifecycle;

/// What an app is doing that keeps it running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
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

/// Keeps an app's work going on until dropped.
pub(crate) struct WorkGuard {
    work: Work,
    lifecycle: Lifecycle,
}

impl WorkGuard {
    /// A guard of work the lifecycle has counted already.
    pub(super) fn counted(work: Work, lifecycle: Lifecycle) -> WorkGuard {
        WorkGuard { work, lifecycle }
    }
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        self.lifecycle.work_ended(self.work);
    }
}

/// What an app is doing now that keeps it running, as whoever decides its freeze reads it, and
/// how long ago the last of it ended, by the engine's clock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppWork {
    /// The work going on now, one for each thing that keeps the app running.
    pub doing: Vec<Work>,
    /// How long ago the last work ended, for an app that does none now and did some.
    pub since_last_ended: Option<Duration>,
}

impl AppWork {
    /// Whether the app does nothing now that keeps it running.
    pub fn is_empty(&self) -> bool {
        self.doing.is_empty()
    }
}

/// The work an app is doing now, and when the last of it ended.
#[derive(Default)]
pub(super) struct OngoingWork {
    doing: Vec<Work>,
    /// When the app last did some work and then none: what a freeze's delay runs from, so an app
    /// that falls silent between two sounds is not frozen in the gap.
    last_ended: Option<Instant>,
}

impl OngoingWork {
    pub(super) fn start(&mut self, work: Work) {
        self.doing.push(work);
    }

    /// One piece of `work` ended, at `now`.
    pub(super) fn end(&mut self, work: Work, now: Instant) {
        let ended = self.doing.iter().position(|doing| *doing == work);
        self.doing
            .swap_remove(ended.expect("work that ends was started"));
        if self.doing.is_empty() {
            self.last_ended = Some(now);
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.doing.is_empty()
    }

    /// What it is at `now`, as whoever decides the app's freeze reads it.
    pub(super) fn at(&self, now: Instant) -> AppWork {
        AppWork {
            doing: self.doing.clone(),
            since_last_ended: (self.last_ended).map(|ended| now.saturating_duration_since(ended)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_works_until_every_piece_it_started_has_ended() {
        let mut work = OngoingWork::default();
        let now = Instant::now();
        assert!(work.is_empty());
        work.start(Work::AudioPlayback);
        work.start(Work::AudioPlayback);
        work.start(Work::PendingRequest);
        work.end(Work::AudioPlayback, now);
        work.end(Work::PendingRequest, now);
        assert!(!work.is_empty());
        assert_eq!(work.at(now).since_last_ended, None, "it still does some");
        work.end(Work::AudioPlayback, now);
        assert!(work.is_empty());
    }

    #[test]
    fn when_the_last_work_ended_is_kept() {
        let mut work = OngoingWork::default();
        let now = Instant::now();
        work.start(Work::CameraCapture);
        work.end(Work::CameraCapture, now);
        let a_second = Duration::from_secs(1);
        assert_eq!(work.at(now + a_second).since_last_ended, Some(a_second));
        let later = now + a_second;
        work.start(Work::AudioCapture);
        assert_eq!(work.at(later).doing, [Work::AudioCapture]);
        work.end(Work::AudioCapture, later);
        assert_eq!(work.at(later).since_last_ended, Some(Duration::ZERO));
    }
}
