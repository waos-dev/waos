//! When the app instances freeze an app, and the one rule that decides it ([`FreezePolicy`]),
//! of what the engine reports of the app ([`FreezeFacts`]): as Android's activity manager freezes
//! a cached app and iOS's RunningBoard suspends one, and the kernel carries it out.
//!
//! An app in sight runs. One out of sight is frozen after a time to save what it must not lose,
//! since a frozen app may be ended with no further word: a hidden one once it has stayed hidden
//! for the policy's delay, so that switching back and forth costs nothing; a paused one, WaOS
//! itself suspended by the system, once the policy's grace period is over, as iOS gives an app
//! five seconds and Android freezes one ten seconds after it left the screen. Whatever keeps it
//! running (its sound, a recording, a request to answer) keeps it so meanwhile, and the time runs
//! again from the moment the last of them went.
//!
//! The invariant: the rule is [`FreezePolicy::freezes`] alone, of what it is handed, so it
//! decides the same whoever applies it and whenever.

use std::time::Duration;

use waos_engine::FreezeFacts;
use waos_engine::bindings::wasdk::platform::lifecycle::LifecycleState;

/// When the app instances freeze an app out of sight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreezePolicy {
    /// How long a hidden app runs on before it is frozen; none never freezes it, which is the
    /// default and what a desktop does, where a hidden window is still at work. A hidden app's
    /// window may be one the user can still reach and close, a card in Android's Recents, and an
    /// app frozen alone hears nothing of it until it is shown again.
    pub freeze_hidden_after: Option<Duration>,
    /// How long apps run on once WaOS is suspended, before they are frozen: under what the
    /// system gives WaOS itself. None at all by default.
    pub suspend_grace_period: Duration,
}

impl FreezePolicy {
    /// Whether an app `facts` are true of is frozen, under this policy.
    pub fn freezes(&self, facts: &FreezeFacts) -> bool {
        if facts.inhibited {
            return false;
        }
        // A hidden app's delay runs through a suspension of WaOS; a paused one's from the
        // suspension.
        let (delay, waited) = match facts.state {
            LifecycleState::Resumed | LifecycleState::Inactive => return false,
            LifecycleState::Hidden => match self.freeze_hidden_after {
                Some(delay) => (delay, facts.out_of_sight_for),
                None => return false,
            },
            LifecycleState::Paused => (self.suspend_grace_period, facts.in_state_for),
        };
        // The delay runs from the later moment: that one, or when its last inhibitor went.
        let out_of_use_for = match facts.uninhibited_for {
            Some(uninhibited_for) => waited.min(uninhibited_for),
            None => waited,
        };
        out_of_use_for >= delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LifecycleState::{Hidden, Inactive, Paused, Resumed};

    const DELAY: Duration = Duration::from_secs(5);
    const A_MOMENT: Duration = Duration::from_millis(1);

    const GRACE_PERIOD: Duration = Duration::from_secs(3);

    const AFTER_DELAY: FreezePolicy = FreezePolicy {
        freeze_hidden_after: Some(DELAY),
        suspend_grace_period: Duration::ZERO,
    };

    const WITH_GRACE_PERIOD: FreezePolicy = FreezePolicy {
        freeze_hidden_after: Some(DELAY),
        suspend_grace_period: GRACE_PERIOD,
    };

    /// An app in `state` for `in_state_for`, in sight before, nothing inhibiting its freeze, nor
    /// ever having.
    fn app(state: LifecycleState, in_state_for: Duration) -> FreezeFacts {
        FreezeFacts {
            state,
            in_state_for,
            out_of_sight_for: in_state_for,
            inhibited: false,
            uninhibited_for: None,
        }
    }

    #[test]
    fn an_app_in_sight_runs_however_long() {
        for state in [Resumed, Inactive] {
            assert!(!AFTER_DELAY.freezes(&app(state, DELAY * 2)));
        }
    }

    #[test]
    fn a_hidden_app_is_frozen_once_the_delay_is_over() {
        assert!(!AFTER_DELAY.freezes(&app(Hidden, DELAY - A_MOMENT)));
        assert!(AFTER_DELAY.freezes(&app(Hidden, DELAY)));
    }

    #[test]
    fn the_default_policy_freezes_an_app_only_when_waos_is_suspended() {
        let policy = FreezePolicy::default();
        assert!(!policy.freezes(&app(Hidden, DELAY * 2)));
        assert!(policy.freezes(&app(Paused, Duration::ZERO)));
    }

    #[test]
    fn a_paused_app_runs_through_the_grace_period_and_is_frozen_after() {
        assert!(!WITH_GRACE_PERIOD.freezes(&app(Paused, GRACE_PERIOD - A_MOMENT)));
        assert!(WITH_GRACE_PERIOD.freezes(&app(Paused, GRACE_PERIOD)));
    }

    #[test]
    fn an_inhibitor_keeps_an_app_running_hidden_or_paused() {
        let inhibited = |state| FreezeFacts {
            inhibited: true,
            ..app(state, DELAY * 2)
        };
        assert!(!AFTER_DELAY.freezes(&inhibited(Hidden)));
        assert!(!AFTER_DELAY.freezes(&inhibited(Paused)));
    }

    #[test]
    fn a_paused_app_whose_last_inhibitor_went_gets_the_grace_period_again() {
        let silent_for = |uninhibited_for| FreezeFacts {
            uninhibited_for: Some(uninhibited_for),
            ..app(Paused, DELAY * 10)
        };
        assert!(!WITH_GRACE_PERIOD.freezes(&silent_for(A_MOMENT)));
        assert!(WITH_GRACE_PERIOD.freezes(&silent_for(GRACE_PERIOD)));
    }

    /// An app hidden long ago that fell silent a moment ago: the gap between two sounds.
    #[test]
    fn the_delay_runs_again_from_the_moment_the_last_inhibitor_went() {
        let silent_for = |uninhibited_for| FreezeFacts {
            uninhibited_for: Some(uninhibited_for),
            ..app(Hidden, DELAY * 10)
        };
        assert!(!AFTER_DELAY.freezes(&silent_for(A_MOMENT)));
        assert!(AFTER_DELAY.freezes(&silent_for(DELAY)));
    }

    /// WaOS was suspended and resumed while the app was hidden: hidden again only a moment ago,
    /// and out of sight all along.
    #[test]
    fn a_hidden_apps_delay_runs_through_a_suspension() {
        let hidden_again = |out_of_sight_for| FreezeFacts {
            out_of_sight_for,
            ..app(Hidden, A_MOMENT)
        };
        assert!(!AFTER_DELAY.freezes(&hidden_again(DELAY - A_MOMENT)));
        assert!(AFTER_DELAY.freezes(&hidden_again(DELAY)));
    }

    /// An app that answered a request long ago and was hidden a moment ago.
    #[test]
    fn the_delay_runs_from_going_out_of_sight_where_that_is_later() {
        let hidden_a_moment_ago = FreezeFacts {
            uninhibited_for: Some(DELAY * 10),
            ..app(Hidden, A_MOMENT)
        };
        assert!(!AFTER_DELAY.freezes(&hidden_a_moment_ago));
    }

    #[test]
    fn a_paused_app_that_answered_what_it_owed_is_frozen_again_at_once() {
        let answered = FreezeFacts {
            uninhibited_for: Some(Duration::ZERO),
            ..app(Paused, DELAY)
        };
        assert!(AFTER_DELAY.freezes(&answered));
    }
}
