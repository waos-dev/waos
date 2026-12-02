//! What runs in WaOS: at most one instance of each installed app, by the app's id, as Windows and
//! Linux call an app single-instance, and only of the app's latest install, as Chromium's App
//! Service keeps its instance registry beside the registry of installed apps. The app instances
//! start what WaOS's open hands them: a program loaded from the package manager, the number of the
//! change that installed it, the open's configuration, and a way to make what it runs with, made only once
//! they decide to start it; they stop an instance when asked, or when an install or a removal of
//! its app makes it outdated ([`PackageChange`]), as Android's activity manager stops a package
//! the package manager replaces or removes. They freeze an instance that has been out of sight
//! long enough with nothing keeping it running, by the policy they are handed
//! ([`FreezePolicy`]), of what the engine reports of it (its sight and what keeps it running), at
//! each tick of the engine's time and as WaOS is suspended and resumed
//! ([`AppInstances::suspend`]); one started while WaOS is suspended starts frozen, before its
//! first instruction, where the policy freezes a paused app at once. The engine carries the
//! freeze out; the log says each app frozen and unfrozen as the policy's decision for it changes. They know nothing of what is installed, of windows, or of the
//! settings. The instances running ([`RunningInstances`]) are told as each starts and
//! ends, in a watch: the macOS shell keeps each app's window process while its instance runs. An
//! instance runs under its app's id, which names it in WaOS's log, where its output goes under the
//! `program` target, and in what it shows.
//!
//! The invariants: nothing starts an instance but [`AppInstances::start`], and nothing once
//! [`AppInstances::shut_down`] has begun; nothing else in WaOS freezes or unfreezes one, so the
//! policy is the one decider, a freeze it comes to taking at most a tick late. A start and a change of one app take the app's turn
//! (`list`), so a start lands before a change, which stops it if it is of an earlier install, or
//! after it, and is refused as outdated: no instance of an install older than one the app
//! instances were told of is ever listed. An instance is taken out of the list once it ends, by a
//! task of the app instances' runtime, its output told how it ended first, so the list never holds
//! an ended instance and every attach hears its end; every instance writes to an output of its
//! own, so any app running is attached to; and nothing of an instance (its output, what it runs
//! with) is made for an app left running. What a start is handed to make its environment runs in
//! the app's turn, so it must not wait for the package manager's lock on the app, which a removal
//! holds while it asks the app instances to stop the app.

mod freeze_policy;
mod list;

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crate::services::packages::SequenceNumber;
use tokio::sync::watch;
use tracing::Instrument;
use waos_engine::bindings::wasdk::platform::lifecycle::LifecycleState;
use waos_engine::{
    AppInstance, AppLifecycle, AppWork, Engine, HeldProgram, Interval, Program, ProgramEnvironment,
    ProgramOutput,
};
use waos_package::ProgramId;

use crate::launch_outputs::{LaunchOutput, LaunchOutputs};
pub use freeze_policy::FreezePolicy;
use list::{InstanceList, Run};

/// Why a tool the user opens does not open: there is nowhere for its input and output to go.
const NO_TERMINAL: &str = "it is a command-line program, with no window of its own, and WaOS cannot show its terminal yet";

/// What an app is opened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenedFor {
    /// The user opened it from an icon: the library's, the launcher's, the Dock's, a shortcut on
    /// a phone's home screen, or a card brought back from Recents.
    User,
    /// To hand it what the user did outside it: files opened with it, or a click on one of its
    /// notifications.
    HandOver,
    /// A developer opened it, with `waos launch` or from an inspector.
    Development,
}

/// How an app is opened, as macOS's `NSWorkspace.OpenConfiguration` says it.
pub struct OpenConfiguration {
    pub opened_for: OpenedFor,
    /// Whether the instance running is stopped, ending `Replaced`, and the app started again, as
    /// `waos launch` does; otherwise the one running is left as it is.
    pub replaces_running: bool,
    pub arguments: Vec<String>,
    /// The variables it alone adds to its environment.
    pub variables: Vec<(String, String)>,
    /// Whether it is held before its first instruction, for an inspector to listen from its start.
    pub held: bool,
}

impl OpenConfiguration {
    /// An open for `opened_for`; the instance running left as it is.
    pub fn new(opened_for: OpenedFor) -> OpenConfiguration {
        OpenConfiguration {
            opened_for,
            replaces_running: false,
            arguments: Vec::new(),
            variables: Vec::new(),
            held: false,
        }
    }
}

/// What an open came to.
pub enum Opened {
    /// Its instance started now; held, where the configuration asked, until `held` is dropped.
    Started {
        instance: AppInstance,
        held: Option<HeldProgram>,
    },
    /// Its instance was running already, and is left as it is.
    RunningAlready(AppInstance),
}

impl Opened {
    pub fn instance(&self) -> &AppInstance {
        match self {
            Opened::Started { instance, .. } | Opened::RunningAlready(instance) => instance,
        }
    }

    /// What holds the instance before its first instruction, where it started held.
    pub fn held(self) -> Option<HeldProgram> {
        match self {
            Opened::Started { held, .. } => held,
            Opened::RunningAlready(_) => None,
        }
    }
}

/// Why an app did not open.
#[derive(Debug)]
pub enum OpenError {
    /// It is not installed.
    NotInstalled(ProgramId),
    /// It is a tool, which the user opened from an icon: there is nowhere for its input and output
    /// to go.
    Tool(ProgramId),
    /// WaOS is shutting down, and opens no app.
    ShuttingDown(ProgramId),
    /// Its code runs only from a signed library, and there is no certificate to sign one with.
    NoCertificate(ProgramId),
    /// Its program did not load, or its instance did not start, for this.
    Failed(anyhow::Error),
}

/// An open through a handle of a WaOS that has shut down opens nothing.
impl From<crate::ShutDown> for OpenError {
    fn from(shut_down: crate::ShutDown) -> OpenError {
        OpenError::Failed(shut_down.into())
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NotInstalled(id) => write!(f, "{id} is not installed"),
            OpenError::Tool(id) => write!(f, "{id} could not be opened: {NO_TERMINAL}"),
            OpenError::ShuttingDown(id) => {
                write!(f, "{id} could not be opened: WaOS is shutting down")
            }
            OpenError::NoCertificate(id) => write!(
                f,
                "{id} could not be opened: there is no certificate to sign its code with"
            ),
            OpenError::Failed(error) => write!(f, "{error:#}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// The instances running, by their app's id: what the watch of the instances running holds.
pub type RunningInstances = BTreeMap<ProgramId, AppInstance>;

/// Why the app instances did not start an app.
#[derive(Debug)]
pub enum StartError {
    /// WaOS is shutting down, and starts no app.
    ShuttingDown,
    /// The install it loaded is older than a change of its app the app instances were told of:
    /// it is loaded again from what is installed now.
    Outdated,
    /// What it runs with could not be made, or its instance did not start, for this.
    Failed(anyhow::Error),
}

/// A change of an app's package, which stops the instance of an earlier install, as the change's
/// number says: one an install replaces ends `Replaced`, one removed `Stopped`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageChange {
    /// Another version of it, or another build, is installed in its place.
    Replaced(SequenceNumber),
    /// It is being removed.
    Removed(SequenceNumber),
}

/// The instances running, at most one per installed app.
pub struct AppInstances {
    list: Arc<InstanceList>,
    engine: Arc<Engine>,
    outputs: Arc<LaunchOutputs>,
    freeze: FreezePolicy,
    /// Whether the system suspended WaOS: an app started meanwhile starts frozen, where the
    /// policy freezes a paused app at once.
    suspended: AtomicBool,
    /// The task that applies the freeze policy to every instance at each tick of the engine's
    /// clock, ended with the instances.
    freezing: tokio::task::JoinHandle<()>,
    /// Where the instances' ends are waited for.
    runtime: tokio::runtime::Handle,
}

impl AppInstances {
    /// No instance running yet, on `engine`, each frozen as `freeze` says, each instance's end
    /// waited for on `runtime`.
    pub fn new(
        engine: Arc<Engine>,
        freeze: FreezePolicy,
        runtime: tokio::runtime::Handle,
    ) -> AppInstances {
        let list = Arc::new(InstanceList::new(watch::Sender::default()));
        let freezing = runtime.spawn(follow_freeze_policy(
            engine.clock().interval(FREEZE_POLICY_PERIOD),
            Arc::downgrade(&list),
            freeze,
        ));
        AppInstances {
            list,
            engine,
            outputs: Arc::default(),
            freeze,
            suspended: AtomicBool::new(false),
            freezing,
            runtime,
        }
    }

    /// Starts the app `id`'s `program`, loaded from the install the change numbered `sequence`
    /// made, as `configuration` says, once no other start or stop of it is under way, and answers
    /// its instance; or the one running, where `configuration` leaves it as it is. Refuses where
    /// WaOS is shutting down, or the install is outdated. What it runs with is made by
    /// `environment` once the start is decided, in the app's turn, with an output of its own; its
    /// end is waited for on a task of the app instances' runtime.
    pub async fn start(
        &self,
        id: &ProgramId,
        program: &Program,
        sequence: SequenceNumber,
        configuration: &OpenConfiguration,
        environment: impl FnOnce() -> anyhow::Result<ProgramEnvironment>,
    ) -> Result<Opened, StartError> {
        let turn = self.list.turn_of(id).await;
        if self.list.is_closed() {
            return Err(StartError::ShuttingDown);
        }
        if self.list.is_outdated(id, sequence) {
            return Err(StartError::Outdated);
        }
        if configuration.replaces_running {
            if self.list.end(id, true).await {
                tracing::info!(%id, "a later instance of the app: the one before stopped");
            }
        } else if let Some(instance) = self.list.instance(id) {
            return Ok(Opened::RunningAlready(instance));
        }
        let environment = environment().map_err(StartError::Failed)?;
        let output = self.outputs.launched(id);
        let environment = ProgramEnvironment {
            output: Some(Arc::clone(&output) as Arc<dyn ProgramOutput>),
            ..environment
        };
        let (instance, held) = if configuration.held {
            let (instance, held) =
                (self.engine.run_held(program, environment)).map_err(StartError::Failed)?;
            // Held, it runs no code until it is let go: frozen meanwhile where the policy says.
            if self.freeze.freezes(&instance.lifecycle(), &instance.work()) {
                instance.freeze();
            }
            (instance, Some(held))
        } else if self.starts_frozen() {
            let instance =
                (self.engine.run_frozen(program, environment)).map_err(StartError::Failed)?;
            (instance, None)
        } else {
            let instance = (self.engine.run(program, environment)).map_err(StartError::Failed)?;
            (instance, None)
        };
        let run = self.list.list(id, instance.clone(), sequence);
        drop(turn);
        self.take_out_once_ended(run, output);
        Ok(Opened::Started { instance, held })
    }

    /// Stops the instance of the app `id` that `change` makes outdated, one of an earlier install,
    /// once a start or stop of the app under way is done, and waits until it has ended; and
    /// refuses every start of an earlier install from now on.
    pub async fn stop_for_change(&self, id: &ProgramId, change: PackageChange) {
        let (sequence, replaced) = match change {
            PackageChange::Replaced(sequence) => (sequence, true),
            PackageChange::Removed(sequence) => (sequence, false),
        };
        let _turn = self.list.turn_of(id).await;
        if self.list.record_change(id, sequence) && self.list.end(id, replaced).await {
            tracing::info!(%id, ?change, "its instance is stopped for a change of its package");
        }
    }

    /// Stops the instance of the app `id`, if any, once an open under way is done, and waits until
    /// it has ended: it is out of the list first, so nothing finds it running meanwhile. Answers
    /// whether one ran.
    pub async fn stop(&self, id: &ProgramId) -> bool {
        self.list.stop(id, false).await
    }

    /// The instances running now, and each change of them from now on.
    pub fn running(&self) -> watch::Receiver<RunningInstances> {
        self.list.instances_running()
    }

    /// The instance of the app `id` running now, if one is.
    pub fn instance(&self, id: &ProgramId) -> Option<AppInstance> {
        self.list.instance(id)
    }

    /// What the last run of `id` writes, and how it ended, while it runs, and after it ended
    /// until one attach heard how: an ended run's output is let go as it is handed out, its end
    /// what its attach hears first.
    pub fn output(&self, id: &ProgramId) -> Option<Arc<LaunchOutput>> {
        let output = self.outputs.of(id)?;
        if output.has_ended() {
            self.outputs.heard(id, &output);
        }
        Some(output)
    }

    /// The instances running now, in no order: what a quit asks, which a phone's system never
    /// does.
    pub fn instances(&self) -> Vec<AppInstance> {
        self.list.instances()
    }

    /// The system suspends WaOS: every instance is paused and draws nothing from now, and is
    /// frozen as the policy says, at once or once its grace period is over. Answers the wait until
    /// none of their GPU work is in flight; none where WaOS is suspended already, which this
    /// leaves as it is.
    pub fn suspend(&self) -> Option<impl Future<Output = ()> + Send + 'static + use<>> {
        if self.suspended.swap(true, Ordering::SeqCst) {
            return None;
        }
        let gpu_work_done = self.engine.suspend();
        apply_freeze_policy(&self.list, &self.freeze);
        Some(gpu_work_done)
    }

    /// The system resumes WaOS: every instance is back in the state its views give, and runs
    /// unless the policy freezes it still, as one hidden long enough. Nothing where WaOS is not
    /// suspended.
    pub fn resume(&self) {
        if !self.suspended.swap(false, Ordering::SeqCst) {
            return;
        }
        self.engine.resume();
        apply_freeze_policy(&self.list, &self.freeze);
    }

    /// Whether an app started now starts frozen, before its first instruction: while WaOS is
    /// suspended, where the policy freezes an app paused from its first moment, with no work yet.
    fn starts_frozen(&self) -> bool {
        let paused = AppLifecycle {
            state: LifecycleState::Paused,
            in_state_for: Duration::ZERO,
            out_of_sight_for: Some(Duration::ZERO),
        };
        self.suspended.load(Ordering::SeqCst) && self.freeze.freezes(&paused, &AppWork::default())
    }

    /// Stops every instance and waits until each has ended.
    pub async fn stop_all(&self) {
        let ends: Vec<_> = (self.list.instances().into_iter())
            .map(|instance| {
                instance.stop();
                instance.wait()
            })
            .collect();
        futures::future::join_all(ends).await;
    }

    /// Refuses every start from now on, lets the starts under way finish, then stops every
    /// instance and waits until each has ended: as WaOS shuts down.
    pub async fn shut_down(&self) {
        self.list.close().await;
        self.stop_all().await;
    }

    /// Takes `run` out of the list once its instance ends, on a task of the app instances'
    /// runtime, telling WaOS's log how long it ran and `output` how it ended first, and letting
    /// go of the output once an attach heard.
    fn take_out_once_ended(&self, run: Run, output: Arc<LaunchOutput>) {
        let (list, outputs) = (Arc::clone(&self.list), Arc::clone(&self.outputs));
        let started_at = Instant::now();
        let span = tracing::info_span!("run", name = %run.app);
        self.runtime.spawn(
            async move {
                let end = run.instance.wait().await;
                tracing::info!(
                    ?end,
                    seconds = started_at.elapsed().as_secs_f64(),
                    frames_presented = run.instance.stats().frames_presented(),
                    "ended"
                );
                if output.ended(run.end(&end)) {
                    outputs.heard(&run.app, &output);
                }
                list.ended(&run);
            }
            .instrument(span),
        );
    }
}

impl Drop for AppInstances {
    /// The freeze policy is applied no more once the instances are gone.
    fn drop(&mut self) {
        self.freezing.abort();
    }
}

/// How often the freeze policy is applied: at each tick of the engine's clock.
const FREEZE_POLICY_PERIOD: Duration = Duration::from_millis(100);

/// Freezes or unfreezes the instances of `list` as `policy` says, at each tick of `interval`,
/// until they are gone.
async fn follow_freeze_policy(
    mut interval: Interval,
    list: Weak<InstanceList>,
    policy: FreezePolicy,
) {
    loop {
        interval.tick().await;
        let Some(list) = list.upgrade() else {
            return;
        };
        apply_freeze_policy(&list, &policy);
    }
}

/// Freezes each instance of `list` that `policy` freezes, and unfreezes every other; says in the
/// log each one it freezes or unfreezes, by its app's id, where that is another decision than the
/// last for it.
fn apply_freeze_policy(list: &InstanceList, policy: &FreezePolicy) {
    for instance in list.instances() {
        let frozen = policy.freezes(&instance.lifecycle(), &instance.work());
        if frozen {
            instance.freeze();
        } else {
            instance.unfreeze();
        }
        if !list.freeze_decided(&instance, frozen) {
            continue;
        }
        let id = instance.name();
        if frozen {
            tracing::info!(%id, "frozen: out of sight long enough, with nothing keeping it running");
        } else {
            tracing::info!(%id, "unfrozen: the freeze policy lets it run");
        }
    }
}

#[cfg(test)]
mod freeze_tests;
#[cfg(test)]
mod tests;
