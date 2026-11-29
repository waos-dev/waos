//! `wasdk:platform/lifecycle`: how much of a program its user can see and reach, the platform
//! asking whether it may end, what the user opened with it, and its freeze.
//!
//! A program's [`Lifecycle`] is held by its views, which derive its state from how they stand on
//! screen; by the engine, which puts every program in `paused` while WaOS is suspended, asks
//! through it before the platform quits, and freezes and unfreezes it when told; and by the
//! program's store, which stops at an epoch tick while it is frozen. The program reads its state
//! and the requests from its side. When the program was hidden or shown is read from the engine's
//! clock (`engine_time`), never the system's, so a test that moves the engine's time moves what
//! the lifecycle reports of it ([`Sight`]) with it.
//!
//! What the engine lets the program do, its execution state, follows from that state, whether it
//! was frozen, and whatever inhibits its freeze, by the one rule in `execution_state`. A part of
//! the engine that knows the program must keep running takes a freeze inhibitor for as long as
//! that is true (`freeze_inhibitor`): whoever plays or records its sound, its capture session,
//! and whatever carries a request it has yet to answer, a request to close one of its views or a
//! view's going among them (`views`).
//!
//! The invariant: the state is never reported from outside. It follows the views' presence by
//! the rule in `state_of_views`, so a program with no view keeps the state it had, and `paused`
//! has one way in, WaOS being suspended (`state`). The execution state is published from one place,
//! here, under the lock its facts are kept under, with the state read inside it, so whoever
//! publishes last sees the latest state. Nothing here knows who reads it: the program's
//! thread, which does not enter a frozen program's code (`running`), and whoever submits its GPU
//! work or keeps its hardware buffers read it at their own doors. What a request to end is, and
//! when it is decided, are in `exit`. What the user opened with the program is news kept until
//! heard (`open_requests`): a request told while the program has no stream of them open waits for
//! its next, and inhibits its freeze while it is carried. The interface is served to a program by
//! `host`.

mod execution_state;
mod exit;
mod freeze_inhibitor;
pub(crate) mod host;
mod open_requests;
mod state;
mod state_of_views;

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures::channel::mpsc;
use tokio::sync::watch;

use crate::bindings::wasdk::platform::lifecycle::{AppExitResponse, LifecycleState};
use crate::engine_time::EngineClock;
use crate::news::{Inhibiting, KeptNews};
use crate::sync::locked;
pub(crate) use execution_state::ExecutionState;
pub use execution_state::Sight;
use execution_state::{execution_state, in_sight};
use exit::ExitListeners;
pub use exit::ExitRequest;
pub(crate) use exit::ExitRequests;
pub(crate) use freeze_inhibitor::FreezeInhibitor;
use freeze_inhibitor::Inhibitors;
pub use freeze_inhibitor::{FreezeInhibitorKind, FreezeInhibitors};
pub use open_requests::OpenRequest;
use state::CurrentState;
pub use state_of_views::Presence;
use state_of_views::state_of_views;

/// One program's lifecycle, as its views derive it, the engine keeps it and the program reads
/// it. Every clone reaches the same one.
#[derive(Clone)]
pub(crate) struct Lifecycle(Arc<Parts>);

struct Parts {
    state: CurrentState,
    exit_listeners: Mutex<ExitListeners>,
    /// What the user opened with the program, kept for its next stream while none is open.
    open_requests: KeptNews<OpenRequest>,
    /// Whether it was frozen, what keeps it running, and since when it has been in its state.
    /// The execution state is published under this lock.
    freeze_tracking: Mutex<FreezeTracking>,
    execution_state: watch::Sender<ExecutionState>,
    /// The engine's clock, which the rule reads when the state moves.
    clock: EngineClock,
}

/// What the lifecycle keeps of the program's freeze: whether it was frozen, its freeze inhibitors,
/// and since when it has been in its state.
struct FreezeTracking {
    /// Whether it was frozen, until it is unfrozen or comes in sight: a freeze that takes while
    /// nothing inhibits it.
    frozen: bool,
    inhibitors: Inhibitors,
    state: LifecycleState,
    state_since: Instant,
    /// Since when it has been hidden or paused, one after the other counted as one stretch.
    out_of_sight_since: Instant,
}

impl Default for Lifecycle {
    /// A program on real time.
    fn default() -> Lifecycle {
        Lifecycle::new(EngineClock::real())
    }
}

impl Lifecycle {
    /// A program that starts `Resumed`, with no stream open and not frozen, by the time `clock`
    /// reads.
    pub(crate) fn new(clock: EngineClock) -> Lifecycle {
        Lifecycle(Arc::new(Parts {
            state: CurrentState::new(),
            exit_listeners: Mutex::default(),
            open_requests: KeptNews::default(),
            freeze_tracking: Mutex::new(FreezeTracking {
                frozen: false,
                inhibitors: Inhibitors::default(),
                state: LifecycleState::Resumed,
                state_since: clock.now(),
                out_of_sight_since: clock.now(),
            }),
            execution_state: watch::Sender::new(ExecutionState::Running),
            clock,
        }))
    }

    /// The program's state now.
    pub(crate) fn state(&self) -> LifecycleState {
        self.0.state.now()
    }

    /// Each change of the program's state from now on, on a stream of its own.
    pub(crate) fn state_changes(&self) -> mpsc::UnboundedReceiver<LifecycleState> {
        self.0.state.changes()
    }

    /// The program's views stand as `views` say: its state follows, by the rule of
    /// [`state_of_views`], and its streams hear it unless it was in that state already. A program
    /// with no view keeps its state. In sight, a frozen program is frozen no more.
    pub(crate) fn follow_views(&self, views: impl IntoIterator<Item = Presence>) {
        if let Some(state) = state_of_views(views) {
            self.0.state.of_views(state);
            self.publish_execution_state();
        }
    }

    /// WaOS is suspended: the program is `paused`, and draws nothing while it runs.
    pub(crate) fn waos_suspended(&self) {
        self.0.state.waos_suspended();
        self.publish_execution_state();
    }

    /// WaOS resumed: the program is back in the state its views give, and runs if that shows it.
    pub(crate) fn waos_resumed(&self) {
        self.0.state.waos_resumed();
        self.publish_execution_state();
    }

    /// The requests to end the program from now on, on a stream of their own.
    pub(crate) fn exit_requests(&self) -> ExitRequests {
        locked(&self.0.exit_listeners).listen()
    }

    /// Asks the program whether it may end: every stream open receives a request, even while an
    /// earlier one is undecided. Answers once every stream has answered, and at once when none is
    /// open: cancel if any cancelled, exit otherwise. The request inhibits the program's freeze
    /// until it has answered, or the question is let go.
    pub(crate) fn request_exit(
        &self,
    ) -> impl Future<Output = AppExitResponse> + Send + 'static + use<> {
        let pending = self.inhibit_freeze(FreezeInhibitorKind::PendingRequest);
        let answer = locked(&self.0.exit_listeners).ask();
        async move {
            let answer = answer.await;
            drop(pending);
            answer
        }
    }

    /// The user opened `request`'s files and links with the program: every stream of its open
    /// requests hears it, or, while none is open, the next one the program opens; its freeze
    /// inhibited until it has read it on each.
    pub(crate) fn open_requested(&self, request: OpenRequest) {
        self.0.open_requests.tell(request, self);
    }

    /// What the user opens with the program from now on, on a stream of its own, after what
    /// waited for one.
    pub(crate) fn open_requests(&self) -> mpsc::UnboundedReceiver<Inhibiting<OpenRequest>> {
        self.0.open_requests.subscribe(self)
    }

    /// Freezes the program until [`unfreeze`](Self::unfreeze), or until it comes in sight: it is
    /// frozen whenever nothing inhibits its freeze meanwhile. Nothing for a program in sight.
    pub(crate) fn freeze(&self) {
        self.publish_execution_state_with(|tracking, _| tracking.frozen = true);
    }

    /// Unfreezes the program: it runs from now on.
    pub(crate) fn unfreeze(&self) {
        self.publish_execution_state_with(|tracking, _| tracking.frozen = false);
    }

    /// How the program stands in sight now, by the engine's clock: what its freeze is decided by
    /// beside what keeps it running.
    pub(crate) fn sight(&self) -> Sight {
        let now = self.0.clock.now();
        let mut tracking = locked(&self.0.freeze_tracking);
        tracking.follow(self.0.state.now(), now);
        let since = |moment: Instant| now.saturating_duration_since(moment);
        Sight {
            state: tracking.state,
            in_state_for: since(tracking.state_since),
            out_of_sight_for: (!in_sight(tracking.state))
                .then(|| since(tracking.out_of_sight_since)),
        }
    }

    /// What keeps the program running now, by the engine's clock: what its freeze is decided by
    /// beside its sight.
    pub(crate) fn freeze_inhibitors(&self) -> FreezeInhibitors {
        let now = self.0.clock.now();
        locked(&self.0.freeze_tracking).inhibitors.at(now)
    }

    /// Prevents the program's freeze until what is answered is dropped: a frozen program runs at
    /// once, and is frozen again once nothing inhibits it.
    pub(crate) fn inhibit_freeze(&self, kind: FreezeInhibitorKind) -> FreezeInhibitor {
        self.publish_execution_state_with(|tracking, _| tracking.inhibitors.add(kind));
        FreezeInhibitor::counted(kind, self.clone())
    }

    /// An inhibitor of `kind` was dropped: a frozen program is frozen again once it was the last.
    fn freeze_inhibitor_dropped(&self, kind: FreezeInhibitorKind) {
        self.publish_execution_state_with(|tracking, now| tracking.inhibitors.remove(kind, now));
    }

    /// The program's execution state now, and each change of it: what every part of the engine
    /// that treats a frozen program differently reads. Whoever holds what `borrow` answers holds
    /// the state as it is, since a change waits for it: how GPU work is kept from starting once a
    /// freeze has taken.
    pub(crate) fn execution_state(&self) -> watch::Receiver<ExecutionState> {
        self.0.execution_state.subscribe()
    }

    /// Whether the program is frozen.
    pub(crate) fn is_frozen(&self) -> bool {
        *self.0.execution_state.borrow() == ExecutionState::Frozen
    }

    fn publish_execution_state(&self) {
        self.publish_execution_state_with(|_, _| {});
    }

    /// Publishes the execution state, after `adjust` changed what it follows from, with the
    /// clock at the moment it is handed. The state is read under the lock, so the last
    /// publication always sees the latest state.
    fn publish_execution_state_with(&self, adjust: impl FnOnce(&mut FreezeTracking, Instant)) {
        let now = self.0.clock.now();
        let mut tracking = locked(&self.0.freeze_tracking);
        adjust(&mut tracking, now);
        tracking.follow(self.0.state.now(), now);
        // A program on screen draws: whoever froze it decides again once it is out of sight.
        if in_sight(tracking.state) {
            tracking.frozen = false;
        }
        let inhibited = !tracking.inhibitors.is_empty();
        let decided = execution_state(tracking.state, tracking.frozen, inhibited);
        self.0.execution_state.send_if_modified(|published| {
            let changed = *published != decided;
            *published = decided;
            changed
        });
    }
}

impl FreezeTracking {
    /// The program is in `state` at `now`: since when it has been in it, and out of sight, moves
    /// where it changed.
    fn follow(&mut self, state: LifecycleState, now: Instant) {
        if self.state == state {
            return;
        }
        if in_sight(self.state) {
            self.out_of_sight_since = now;
        }
        self.state = state;
        self.state_since = now;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::FutureExt;

    use super::*;
    use crate::ManualTime;

    const FOCUSED: Presence = Presence {
        on_screen: true,
        occluded: false,
        focused: true,
    };
    const OFF_SCREEN: Presence = Presence {
        on_screen: false,
        occluded: false,
        focused: false,
    };

    /// A program out of sight, WaOS suspended, frozen, on time that stands still: what every
    /// test of a frozen program starts from.
    fn frozen() -> Lifecycle {
        let lifecycle = Lifecycle::new(ManualTime::new().clock());
        lifecycle.waos_suspended();
        lifecycle.freeze();
        assert!(lifecycle.is_frozen());
        lifecycle
    }

    #[test]
    fn the_state_follows_the_views_and_is_heard_once() {
        let lifecycle = Lifecycle::default();
        let mut states = lifecycle.state_changes();
        lifecycle.follow_views([OFF_SCREEN]);
        lifecycle.follow_views([OFF_SCREEN]);
        lifecycle.follow_views([OFF_SCREEN, FOCUSED]);
        assert_eq!(lifecycle.state(), LifecycleState::Resumed);
        assert_eq!(states.try_recv().unwrap(), LifecycleState::Hidden);
        assert_eq!(states.try_recv().unwrap(), LifecycleState::Resumed);
        assert!(states.try_recv().is_err(), "each change is heard once");
    }

    #[test]
    fn a_program_with_no_view_keeps_its_state() {
        let lifecycle = Lifecycle::default();
        lifecycle.follow_views([OFF_SCREEN]);
        lifecycle.follow_views([]);
        assert_eq!(lifecycle.state(), LifecycleState::Hidden);
    }

    #[test]
    fn a_hidden_program_is_frozen_until_it_is_unfrozen() {
        let lifecycle = Lifecycle::default();
        lifecycle.follow_views([OFF_SCREEN]);
        lifecycle.freeze();
        assert!(lifecycle.is_frozen());
        lifecycle.unfreeze();
        assert!(!lifecycle.is_frozen());
    }

    #[test]
    fn a_frozen_program_shown_is_frozen_no_more() {
        let lifecycle = Lifecycle::default();
        lifecycle.follow_views([OFF_SCREEN]);
        lifecycle.freeze();
        lifecycle.follow_views([FOCUSED]);
        assert!(!lifecycle.is_frozen(), "shown, it runs at once");
        lifecycle.follow_views([OFF_SCREEN]);
        assert!(
            !lifecycle.is_frozen(),
            "hidden again, until it is frozen again"
        );
    }

    #[test]
    fn a_program_in_sight_is_not_frozen() {
        let lifecycle = Lifecycle::default();
        lifecycle.freeze();
        assert!(!lifecycle.is_frozen());
        lifecycle.follow_views([OFF_SCREEN]);
        assert!(!lifecycle.is_frozen(), "the freeze told in sight is over");
    }

    #[test]
    fn the_app_suspending_pauses_every_program_and_resuming_gives_it_its_views_state() {
        let lifecycle = Lifecycle::default();
        let mut states = lifecycle.state_changes();
        lifecycle.waos_suspended();
        assert_eq!(lifecycle.state(), LifecycleState::Paused);
        assert_eq!(
            *lifecycle.execution_state().borrow(),
            ExecutionState::Background,
            "not frozen, it runs and draws nothing"
        );
        lifecycle.waos_resumed();
        assert_eq!(lifecycle.state(), LifecycleState::Resumed);
        let heard: Vec<_> = std::iter::from_fn(|| states.try_recv().ok()).collect();
        assert_eq!(heard, [LifecycleState::Paused, LifecycleState::Resumed]);
    }

    /// WaOS was suspended and resumed while the program was hidden: hidden again only now, and
    /// out of sight all along.
    #[test]
    fn a_hidden_programs_time_out_of_sight_runs_through_a_suspension() {
        let time = ManualTime::new();
        let lifecycle = Lifecycle::new(time.clock());
        lifecycle.follow_views([OFF_SCREEN]);
        time.elapse(Duration::from_secs(2));
        lifecycle.waos_suspended();
        time.elapse(Duration::from_secs(1));
        lifecycle.waos_resumed();

        let sight = lifecycle.sight();
        assert_eq!(sight.state, LifecycleState::Hidden);
        assert_eq!(sight.in_state_for, Duration::ZERO);
        assert_eq!(sight.out_of_sight_for, Some(Duration::from_secs(3)));
    }

    #[test]
    fn a_frozen_program_is_unfrozen_to_answer_and_frozen_again_once_it_has() {
        let lifecycle = frozen();
        let mut requests = lifecycle.exit_requests();
        let mut answer = lifecycle.request_exit().boxed();
        assert!(!lifecycle.is_frozen(), "unfrozen to answer");
        assert_eq!(
            lifecycle.freeze_inhibitors().taken,
            [FreezeInhibitorKind::PendingRequest]
        );
        assert_eq!((&mut answer).now_or_never(), None);
        requests
            .try_recv()
            .expect("asked")
            .respond(AppExitResponse::Cancel);
        assert_eq!(answer.now_or_never(), Some(AppExitResponse::Cancel));
        assert!(lifecycle.is_frozen(), "answered, and never unfrozen");
        assert_eq!(
            lifecycle.freeze_inhibitors().since_last_dropped,
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn a_question_let_go_lets_the_freeze_take_again() {
        let lifecycle = frozen();
        let _requests = lifecycle.exit_requests();
        let answer = lifecycle.request_exit();
        assert!(!lifecycle.is_frozen());
        drop(answer);
        assert!(lifecycle.is_frozen(), "nobody waits for the answer");
    }

    #[test]
    fn the_execution_state_is_published_as_it_changes() {
        let lifecycle = Lifecycle::default();
        lifecycle.follow_views([OFF_SCREEN]);
        let mut published = lifecycle.execution_state();
        assert_eq!(*published.borrow_and_update(), ExecutionState::Running);
        lifecycle.freeze();
        assert_eq!(published.has_changed().ok(), Some(true));
        assert_eq!(*published.borrow_and_update(), ExecutionState::Frozen);
        lifecycle.freeze();
        assert_eq!(
            published.has_changed().ok(),
            Some(false),
            "frozen already, nothing is published again"
        );
    }

    #[test]
    fn an_inhibitor_unfreezes_a_frozen_program_until_it_is_dropped() {
        let lifecycle = frozen();
        let audible = lifecycle.inhibit_freeze(FreezeInhibitorKind::AudioPlayback);
        assert!(!lifecycle.is_frozen(), "unfrozen at once");
        drop(audible);
        assert!(lifecycle.is_frozen(), "silent, and never unfrozen");
    }

    /// A program's thread derives the state and the engine's threads ask through it.
    #[test]
    fn a_lifecycle_crosses_threads() {
        fn assert_shared<T: Send + Sync>() {}
        assert_shared::<Lifecycle>();
    }
}
