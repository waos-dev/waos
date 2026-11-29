//! The app instances' freeze policy, applied to `examples/forever-shown` under a headless shell,
//! on the engine's time the test moves (`EngineTime::Manual`) rather than real time: an app hidden
//! past the policy's delay is frozen and runs again once shown, and one shown again before it is
//! over waits the whole delay once hidden again; WaOS suspended freezes every app at once, or once the grace period is over, and
//! resumed lets them run; and an app started while WaOS is suspended runs no instruction until it
//! resumes.
//!
//! The policy is applied at each tick of the engine's time, so a test moves the time past a delay
//! a tick at a time instead of waiting. Forever says its count every so often: a count said
//! since a moment is what shows it ran, and `AppInstance::frozen` what shows it stopped.

use std::path::Path;
use std::time::Duration;

use futures::FutureExt as _;
use waos_dev_protocol::RunEvent;
use waos_engine::{EngineTime, ManualTime, Presence, ProgramEnvironment, ProgramView};
use waos_headless::testing::WITHIN;
use waos_headless::{Display, HeadlessShell, Refreshes};

use super::*;
use crate::launch_outputs::Frames;
use crate::testing::engine;

/// How long a hidden app runs on before the app instances freeze it, in these tests: three
/// ticks. Time is moved by whole ticks from the engine's start, so a freeze due at a tick takes
/// at it.
const AFTER_HIDDEN: Duration = Duration::from_millis(300);

/// How long the apps of a test with a grace period run on once WaOS is suspended.
const GRACE_PERIOD: Duration = Duration::from_millis(300);

/// The engine's tick, at which the policy is applied.
const TICK: Duration = Duration::from_millis(100);

const OFF_SCREEN: Presence = Presence {
    on_screen: false,
    occluded: false,
    focused: false,
};
const FOCUSED: Presence = Presence {
    on_screen: true,
    occluded: false,
    focused: true,
};

fn forever_shown() -> ProgramId {
    "dev.example.forevershown".parse().unwrap()
}

/// The app instances freezing by `policy`, on time the test moves, under a headless shell that
/// gives each view a window, focused and in sight.
struct Freezing {
    instances: AppInstances,
    shell: HeadlessShell,
    time: ManualTime,
}

impl Freezing {
    fn new(policy: FreezePolicy) -> Freezing {
        let time = ManualTime::new();
        let shell = HeadlessShell::new(
            Display {
                width: 400,
                height: 300,
                scale: 2.0,
                windows: true,
            },
            Refreshes::WhenAsked,
        );
        let engine = engine::engine_over(shell.shell(), EngineTime::Manual(time.clone()));
        let instances =
            AppInstances::new(Arc::new(engine), policy, tokio::runtime::Handle::current());
        Freezing {
            instances,
            shell,
            time,
        }
    }

    /// Forever-shown, started, and what it says from now on.
    async fn start(&self) -> (AppInstance, Arc<Frames>) {
        let engine = Arc::clone(&self.instances.engine);
        let program = engine
            .load(
                Path::new(waos_test_programs::FOREVER_SHOWN),
                &waos_test_programs::code_of(waos_test_programs::FOREVER_SHOWN),
            )
            .unwrap()
            .named(forever_shown().as_str());
        let configuration = OpenConfiguration::new(OpenedFor::User);
        let opened = (self.instances)
            .start(
                &forever_shown(),
                &program,
                SequenceNumber::nth(0),
                &configuration,
                || Ok(ProgramEnvironment::default()),
            )
            .await
            .unwrap();
        let output = (self.instances.output(&forever_shown()))
            .expect("its output")
            .attach();
        (opened.instance().clone(), output)
    }

    /// The view forever-shown asks for, once it has it.
    async fn view(&self) -> ProgramView {
        tokio::time::timeout(WITHIN, self.shell.view(0))
            .await
            .expect("forever-shown asks for a view")
            .and_then(|shown| shown.view())
            .expect("forever-shown has its view")
    }
}

/// Waits for `instance` to be frozen, at its freeze and out of its code.
async fn frozen(instance: &AppInstance) {
    tokio::time::timeout(WITHIN, instance.frozen())
        .await
        .expect("it is frozen");
}

/// Waits for forever to say a count it reached after what it said so far: it runs.
async fn counts_on(output: &Frames) {
    while let Some(Some(_)) = output.next().now_or_never() {}
    let mut said = String::new();
    let count_said = async {
        while let Some(event) = output.next().await {
            if let RunEvent::Output { bytes, .. } = event {
                said.push_str(&String::from_utf8_lossy(&bytes));
                if said.lines().any(|line| line.starts_with("count ")) && said.ends_with('\n') {
                    return;
                }
            }
        }
        panic!("forever ended before it said a count");
    };
    tokio::time::timeout(WITHIN, count_said)
        .await
        .expect("forever says its count");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_app_is_frozen_once_the_delay_is_over_and_runs_again_once_shown() {
    let freezing = Freezing::new(FreezePolicy {
        freeze_hidden_after: Some(AFTER_HIDDEN),
        ..FreezePolicy::default()
    });
    let (instance, output) = freezing.start().await;
    let view = freezing.view().await;
    counts_on(&output).await;

    view.presence_changed(OFF_SCREEN);
    freezing.time.elapse(AFTER_HIDDEN - TICK);
    counts_on(&output).await;
    freezing.time.elapse(TICK);
    frozen(&instance).await;

    view.presence_changed(FOCUSED);
    counts_on(&output).await;
    instance.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_shown_again_before_the_delay_is_over_waits_the_whole_delay_once_hidden_again() {
    let freezing = Freezing::new(FreezePolicy {
        freeze_hidden_after: Some(AFTER_HIDDEN),
        ..FreezePolicy::default()
    });
    let (instance, output) = freezing.start().await;
    let view = freezing.view().await;

    view.presence_changed(OFF_SCREEN);
    freezing.time.elapse(AFTER_HIDDEN - TICK);
    view.presence_changed(FOCUSED);
    view.presence_changed(OFF_SCREEN);
    freezing.time.elapse(AFTER_HIDDEN - TICK);
    counts_on(&output).await;
    freezing.time.elapse(TICK);
    frozen(&instance).await;
    instance.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn waos_suspended_freezes_every_app_at_once_and_resumed_lets_it_run() {
    let freezing = Freezing::new(FreezePolicy::default());
    let (instance, output) = freezing.start().await;
    freezing.view().await;
    counts_on(&output).await;

    tokio::time::timeout(WITHIN, freezing.instances.suspend())
        .await
        .expect("no GPU work is left in flight");
    frozen(&instance).await;

    freezing.instances.resume();
    counts_on(&output).await;
    instance.stop();
}

/// With a grace period, an app runs on to save what it must not lose, and is frozen once the
/// period is over: as a phone's system gives an app a moment.
#[tokio::test(flavor = "multi_thread")]
async fn with_a_grace_period_a_suspended_app_runs_on_and_is_frozen_once_it_is_over() {
    let freezing = Freezing::new(FreezePolicy {
        suspend_grace_period: GRACE_PERIOD,
        ..FreezePolicy::default()
    });
    let (instance, output) = freezing.start().await;
    freezing.view().await;

    tokio::time::timeout(WITHIN, freezing.instances.suspend())
        .await
        .expect("no GPU work is left in flight");
    freezing.time.elapse(GRACE_PERIOD - TICK);
    counts_on(&output).await;
    freezing.time.elapse(TICK);
    frozen(&instance).await;

    freezing.instances.resume();
    counts_on(&output).await;
    instance.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_started_while_waos_is_suspended_runs_no_instruction_until_it_resumes() {
    let freezing = Freezing::new(FreezePolicy::default());
    tokio::time::timeout(WITHIN, freezing.instances.suspend())
        .await
        .expect("no app runs");

    let (instance, output) = freezing.start().await;
    // Each tick moves the epoch, where code that ran would have its fuel counted, and would be
    // frozen by the policy.
    freezing.time.elapse(AFTER_HIDDEN);
    frozen(&instance).await;
    assert_eq!(instance.stats().fuel_consumed(), 0, "no instruction ran");
    let said: Vec<_> = std::iter::from_fn(|| output.next().now_or_never().flatten()).collect();
    assert_eq!(said, [RunEvent::Started], "it said nothing");

    freezing.instances.resume();
    counts_on(&output).await;
    instance.stop();
}
