//! When the app instances freeze an app, and the one rule that decides it ([`FreezePolicy`]),
//! of what the engine reports of the app: how it stands in sight ([`Sight`]) and what keeps it
//! running ([`FreezeInhibitors`]), as Android's activity manager freezes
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

use waos_engine::bindings::wasdk::platform::lifecycle::LifecycleState;
use waos_engine::{FreezeInhibitors, Sight};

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
    /// Whether an app that stands in `sight` as it does, kept running by `inhibitors`, is frozen
    /// under this policy.
    pub fn freezes(&self, sight: &Sight, inhibitors: &FreezeInhibitors) -> bool {
        if !inhibitors.is_empty() {
            return false;
        }
        // A hidden app's delay runs through a suspension of WaOS; a paused one's from the
        // suspension.
        let (delay, waited) = match (sight.state, sight.out_of_sight_for) {
            (LifecycleState::Resumed | LifecycleState::Inactive, _) | (_, None) => return false,
            (LifecycleState::Hidden, Some(out_of_sight_for)) => match self.freeze_hidden_after {
                Some(delay) => (delay, out_of_sight_for),
                None => return false,
            },
            (LifecycleState::Paused, Some(_)) => (self.suspend_grace_period, sight.in_state_for),
        };
        // The delay runs from the later moment: that one, or when its last inhibitor went.
        let out_of_use_for = match inhibitors.since_last_dropped {
            Some(since_last_dropped) => waited.min(since_last_dropped),
            None => waited,
        };
        out_of_use_for >= delay
    }

    /// Whether an app started now while WaOS is suspended is frozen from its start: paused from
    /// its first moment, with nothing keeping it running yet.
    pub fn freezes_at_start_while_suspended(&self) -> bool {
        let paused_now = Sight {
            state: LifecycleState::Paused,
            in_state_for: Duration::ZERO,
            out_of_sight_for: Some(Duration::ZERO),
        };
        self.freezes(&paused_now, &FreezeInhibitors::default())
    }
}

#[cfg(test)]
mod tests {
    use waos_engine::FreezeInhibitorKind;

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

    /// An app in `state` for `in_state_for`, in sight before.
    fn app(state: LifecycleState, in_state_for: Duration) -> Sight {
        let in_sight = matches!(state, Resumed | Inactive);
        Sight {
            state,
            in_state_for,
            out_of_sight_for: (!in_sight).then_some(in_state_for),
        }
    }

    /// Nothing keeps it running, nor ever did.
    const NOTHING: FreezeInhibitors = FreezeInhibitors {
        taken: Vec::new(),
        since_last_dropped: None,
    };

    /// Nothing keeps it running, the last of what did gone `since` ago.
    fn silent_for(since: Duration) -> FreezeInhibitors {
        FreezeInhibitors {
            since_last_dropped: Some(since),
            ..NOTHING
        }
    }

    #[test]
    fn an_app_in_sight_runs_however_long() {
        for state in [Resumed, Inactive] {
            assert!(!AFTER_DELAY.freezes(&app(state, DELAY * 2), &NOTHING));
        }
    }

    #[test]
    fn a_hidden_app_is_frozen_once_the_delay_is_over() {
        assert!(!AFTER_DELAY.freezes(&app(Hidden, DELAY - A_MOMENT), &NOTHING));
        assert!(AFTER_DELAY.freezes(&app(Hidden, DELAY), &NOTHING));
    }

    #[test]
    fn the_default_policy_freezes_an_app_only_when_waos_is_suspended() {
        let policy = FreezePolicy::default();
        assert!(!policy.freezes(&app(Hidden, DELAY * 2), &NOTHING));
        assert!(policy.freezes(&app(Paused, Duration::ZERO), &NOTHING));
    }

    #[test]
    fn a_paused_app_runs_through_the_grace_period_and_is_frozen_after() {
        assert!(!WITH_GRACE_PERIOD.freezes(&app(Paused, GRACE_PERIOD - A_MOMENT), &NOTHING));
        assert!(WITH_GRACE_PERIOD.freezes(&app(Paused, GRACE_PERIOD), &NOTHING));
    }

    #[test]
    fn an_inhibitor_keeps_an_app_running_hidden_or_paused() {
        let playing = FreezeInhibitors {
            taken: vec![FreezeInhibitorKind::AudioPlayback],
            since_last_dropped: None,
        };
        assert!(!AFTER_DELAY.freezes(&app(Hidden, DELAY * 2), &playing));
        assert!(!AFTER_DELAY.freezes(&app(Paused, DELAY * 2), &playing));
    }

    #[test]
    fn a_paused_app_whose_last_inhibitor_went_gets_the_grace_period_again() {
        let paused = app(Paused, DELAY * 10);
        assert!(!WITH_GRACE_PERIOD.freezes(&paused, &silent_for(A_MOMENT)));
        assert!(WITH_GRACE_PERIOD.freezes(&paused, &silent_for(GRACE_PERIOD)));
    }

    /// An app hidden long ago that fell silent a moment ago: the gap between two sounds.
    #[test]
    fn the_delay_runs_again_from_the_moment_the_last_inhibitor_went() {
        let hidden = app(Hidden, DELAY * 10);
        assert!(!AFTER_DELAY.freezes(&hidden, &silent_for(A_MOMENT)));
        assert!(AFTER_DELAY.freezes(&hidden, &silent_for(DELAY)));
    }

    /// WaOS was suspended and resumed while the app was hidden: hidden again only a moment ago,
    /// and out of sight all along.
    #[test]
    fn a_hidden_apps_delay_runs_through_a_suspension() {
        let hidden_again = |out_of_sight_for| Sight {
            out_of_sight_for: Some(out_of_sight_for),
            ..app(Hidden, A_MOMENT)
        };
        assert!(!AFTER_DELAY.freezes(&hidden_again(DELAY - A_MOMENT), &NOTHING));
        assert!(AFTER_DELAY.freezes(&hidden_again(DELAY), &NOTHING));
    }

    /// An app that answered a request long ago and was hidden a moment ago.
    #[test]
    fn the_delay_runs_from_going_out_of_sight_where_that_is_later() {
        let hidden_a_moment_ago = app(Hidden, A_MOMENT);
        assert!(!AFTER_DELAY.freezes(&hidden_a_moment_ago, &silent_for(DELAY * 10)));
    }

    #[test]
    fn a_paused_app_that_answered_what_it_owed_is_frozen_again_at_once() {
        let paused = app(Paused, DELAY);
        assert!(AFTER_DELAY.freezes(&paused, &silent_for(Duration::ZERO)));
    }

    #[test]
    fn an_app_started_while_waos_is_suspended_is_frozen_from_its_start_unless_given_a_grace_period()
    {
        assert!(AFTER_DELAY.freezes_at_start_while_suspended());
        assert!(!WITH_GRACE_PERIOD.freezes_at_start_while_suspended());
    }
}
