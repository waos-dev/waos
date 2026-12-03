//! Whether an instance may run its code now: not while its app is frozen, and not while its
//! process, or a process above it, was stopped, as `SIGSTOP` stops a process and `SIGCONT`
//! continues it; a stopped process's children freeze with it, as a cgroup's freezer freezes what is
//! under it. A stop is its app's freeze for that part of the tree alone, read at the same two
//! doors: the instance's thread does not enter its run (`activity`), and code busy in it steps out
//! at its next epoch tick (`store`).
//!
//! The invariant: every instance of a process, its workers among them, reads the stop of its
//! process and of every process above it, so a process stopped runs none of its children's code
//! either, and one continued runs again unless its app is frozen or a process above it stopped.

use tokio::sync::watch;

use crate::lifecycle::{ExecutionState, Lifecycle};

/// What decides whether an instance may run its code. Every clone reads the same.
#[derive(Clone)]
pub(crate) struct Runnable {
    execution_state: watch::Receiver<ExecutionState>,
    /// The stop of its process and of each process above it.
    stops: Vec<watch::Receiver<bool>>,
}

impl Runnable {
    /// An instance of a process of the app whose lifecycle is `lifecycle`, stopped while any of
    /// `stops` says so.
    pub(crate) fn new(lifecycle: &Lifecycle, stops: Vec<watch::Receiver<bool>>) -> Runnable {
        Runnable {
            execution_state: lifecycle.execution_state(),
            stops,
        }
    }

    /// Whether the instance may run its code now.
    pub(crate) fn may_run(&self) -> bool {
        let frozen = *self.execution_state.borrow() == ExecutionState::Frozen;
        let stopped = self.stops.iter().any(|stopped| *stopped.borrow());
        !frozen && !stopped
    }

    /// Resolves once the instance may run its code; at once while it may.
    pub(crate) async fn until_it_may_run(mut self) {
        loop {
            // A lifecycle or a stop gone is an app or a process gone: nothing is left to run.
            let thawed = |state: &ExecutionState| *state != ExecutionState::Frozen;
            if self.execution_state.wait_for(thawed).await.is_err() {
                return;
            }
            for stopped in &mut self.stops {
                if stopped.wait_for(|stopped| !*stopped).await.is_err() {
                    return;
                }
            }
            if self.may_run() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;

    use super::*;

    #[test]
    fn a_stopped_process_may_not_run_until_it_is_continued() {
        let lifecycle = Lifecycle::default();
        let (stop, stopped) = watch::channel(false);
        let process = Runnable::new(&lifecycle, vec![stopped]);
        stop.send_replace(true);
        let mut continued = process.clone().until_it_may_run().boxed();
        assert!(!process.may_run());
        assert_eq!((&mut continued).now_or_never(), None);
        stop.send_replace(false);
        assert!(process.may_run());
        assert_eq!(continued.now_or_never(), Some(()));
    }

    #[test]
    fn a_child_of_a_stopped_process_may_not_run_though_it_was_not_stopped() {
        let lifecycle = Lifecycle::default();
        let (stop_parent, parent_stopped) = watch::channel(false);
        let (_stop_child, child_stopped) = watch::channel(false);
        let child = Runnable::new(&lifecycle, vec![child_stopped, parent_stopped]);
        stop_parent.send_replace(true);
        assert!(!child.may_run());
    }

    #[test]
    fn a_process_of_a_frozen_app_may_not_run_though_it_was_not_stopped() {
        let lifecycle = Lifecycle::default();
        let (_stop, stopped) = watch::channel(false);
        let process = Runnable::new(&lifecycle, vec![stopped]);
        lifecycle.waos_suspended();
        lifecycle.freeze();
        assert!(!process.may_run());
    }
}
