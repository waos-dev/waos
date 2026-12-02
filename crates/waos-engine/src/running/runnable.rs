//! Whether an instance may run its code now: not while its program is frozen, and not while it is
//! part of a process that was stopped, as `SIGSTOP` stops a process and `SIGCONT` continues it. A
//! process's stop is its program's freeze for that process alone, read at the same two doors: the
//! instance's thread does not enter its run (`activity`), and code busy in it steps out at its
//! next epoch tick (`store`).
//!
//! The invariant: every instance of a process, its workers among them, reads the process's one
//! stop, so a process stopped runs none of its code, and one continued runs again unless its
//! program is frozen.

use tokio::sync::watch;

use crate::lifecycle::{ExecutionState, Lifecycle};

/// What decides whether an instance may run its code. Every clone reads the same.
#[derive(Clone)]
pub(crate) struct Runnable {
    execution_state: watch::Receiver<ExecutionState>,
    /// A process's stop; none for the program's own instances, which only a freeze stops.
    stopped: Option<watch::Receiver<bool>>,
}

impl Runnable {
    /// An instance of the program whose lifecycle is `lifecycle`: its main one or a worker.
    pub(crate) fn of_program(lifecycle: &Lifecycle) -> Runnable {
        Runnable {
            execution_state: lifecycle.execution_state(),
            stopped: None,
        }
    }

    /// An instance of a process of that program, stopped while `stopped` says so.
    pub(crate) fn of_process(lifecycle: &Lifecycle, stopped: watch::Receiver<bool>) -> Runnable {
        Runnable {
            execution_state: lifecycle.execution_state(),
            stopped: Some(stopped),
        }
    }

    /// Whether the instance may run its code now.
    pub(crate) fn may_run(&self) -> bool {
        let frozen = *self.execution_state.borrow() == ExecutionState::Frozen;
        let stopped = self
            .stopped
            .as_ref()
            .is_some_and(|stopped| *stopped.borrow());
        !frozen && !stopped
    }

    /// Resolves once the instance may run its code; at once while it may.
    pub(crate) async fn until_it_may_run(mut self) {
        loop {
            // A lifecycle or a stop gone is a program or a process gone: nothing is left to run.
            let thawed = |state: &ExecutionState| *state != ExecutionState::Frozen;
            if self.execution_state.wait_for(thawed).await.is_err() {
                return;
            }
            if let Some(stopped) = &mut self.stopped
                && stopped.wait_for(|stopped| !*stopped).await.is_err()
            {
                return;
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
        let process = Runnable::of_process(&lifecycle, stopped);
        stop.send_replace(true);
        let mut continued = process.clone().until_it_may_run().boxed();
        assert!(!process.may_run());
        assert_eq!((&mut continued).now_or_never(), None);
        stop.send_replace(false);
        assert!(process.may_run());
        assert_eq!(continued.now_or_never(), Some(()));
    }

    #[test]
    fn a_process_of_a_frozen_program_may_not_run_though_it_was_not_stopped() {
        let lifecycle = Lifecycle::default();
        let (_stop, stopped) = watch::channel(false);
        let process = Runnable::of_process(&lifecycle, stopped);
        lifecycle.waos_suspended();
        lifecycle.freeze();
        assert!(!process.may_run());
    }
}
