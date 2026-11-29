//! What the engine lets an app do now, its execution state, and what the engine reports of an app
//! for whoever decides its freeze. The name is the systems' own: Windows'
//! `ApplicationExecutionState`, Apple's execution states.
//!
//! An app runs unless it was frozen (`AppInstance::freeze`). A freeze holds until the app is
//! unfrozen or comes in sight, since an app on screen draws; while something the app does keeps
//! it running (`freeze_inhibitor`) it runs, since one with a request to answer answers, and is
//! frozen again once that is over. While WaOS is suspended an app that runs draws nothing:
//! nothing is on screen, and iOS refuses GPU work from a suspended app. Why freezing is worth it,
//! and what was measured: a frozen app uses no CPU, and gives back the driver's GPU memory about
//! a second later. When an app is frozen is decided outside the engine, by the app instances'
//! policy, which reads [`FreezeFacts`].
//!
//! The lifecycle publishes the state, and every part of the engine that behaves differently for
//! an app that is not running reads it there, at its own door: the app's thread, which does not
//! enter a frozen app's code, and whoever submits its GPU work.
//!
//! The invariant: the state is this function alone, of what it is handed, so it is the same
//! whoever publishes it and whenever.

use std::time::Duration;

use crate::bindings::wasdk::platform::lifecycle::LifecycleState;

/// What the engine lets an app do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionState {
    /// Its code runs, and it may draw.
    Running,
    /// Its code runs and it draws nothing: WaOS is suspended, and the app is not frozen, or
    /// something keeps it running. The name is iOS's for this state.
    Background,
    /// None of its code runs, until it is unfrozen.
    Frozen,
}

/// How an app stands now, as whoever decides its freeze reads it: in sight or not and for how
/// long, and whether anything keeps it running, by the engine's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreezeFacts {
    /// Its state, as its views and WaOS's suspension give it.
    pub state: LifecycleState,
    /// How long it has been in `state`.
    pub in_state_for: Duration,
    /// How long it has been hidden or paused, one after the other counted as one stretch; none
    /// of it while it is in sight.
    pub out_of_sight_for: Duration,
    /// Whether anything keeps it running now: sound it plays that is audible, a recording, a
    /// camera, a request it has yet to answer.
    pub inhibited: bool,
    /// How long ago the last thing keeping it running went, for an app that had one.
    pub uninhibited_for: Option<Duration>,
}

/// The execution state of an app in `state`, frozen where `frozen` says, kept running where
/// `inhibited` says. An app in sight is never frozen (`Lifecycle`).
pub(super) fn execution_state(
    state: LifecycleState,
    frozen: bool,
    inhibited: bool,
) -> ExecutionState {
    if frozen && !inhibited {
        ExecutionState::Frozen
    } else if state == LifecycleState::Paused {
        ExecutionState::Background
    } else {
        ExecutionState::Running
    }
}

/// Whether an app in `state` has a view on screen.
pub(super) fn in_sight(state: LifecycleState) -> bool {
    matches!(state, LifecycleState::Resumed | LifecycleState::Inactive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExecutionState::{Background, Frozen, Running};
    use LifecycleState::{Hidden, Inactive, Paused, Resumed};

    #[test]
    fn a_frozen_app_with_nothing_keeping_it_running_is_frozen() {
        assert_eq!(execution_state(Hidden, true, false), Frozen);
        assert_eq!(execution_state(Paused, true, false), Frozen);
    }

    #[test]
    fn an_app_not_frozen_runs() {
        for state in [Resumed, Inactive, Hidden] {
            assert_eq!(execution_state(state, false, false), Running);
        }
    }

    #[test]
    fn a_frozen_app_something_keeps_running_runs_drawing_nothing_while_waos_is_suspended() {
        assert_eq!(execution_state(Hidden, true, true), Running);
        assert_eq!(execution_state(Paused, true, true), Background);
    }

    #[test]
    fn an_app_not_frozen_draws_nothing_while_waos_is_suspended() {
        assert_eq!(execution_state(Paused, false, false), Background);
    }
}
