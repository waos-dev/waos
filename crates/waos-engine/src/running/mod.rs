//! Processes as they run: each an instance of an app's code on a thread of its own, with a
//! single-threaded tokio runtime and one store, and each of its workers likewise (`worker`), from
//! the moment it starts to the moment it ends. [`Process`] is the handle the shell, the engine and
//! a parent hold on one; [`ExitStatus`] is how it ended.
//!
//! **Processes form a tree.** WaOS starts one when the user opens an app ([`Process::start`]); a
//! process starts others (`child`, through `processes.start`). A child gets only what its parent
//! gives it, ends with its parent, and freezes with it: whether an instance may run reads its
//! app's freeze and the stop of its process and of every process above it (`runnable`).
//!
//! **A process acts for the app the user opened**, its tree's root: every process of the tree
//! shares that app's state ([`RunningApp`]: its views, lifecycle, stats, access, what it is
//! doing), so what a child costs and uses shows as the app's, and its access is the app's, decided
//! by the app's grants only where it was given them.
//!
//! The invariant: each store lives on its instance's thread alone, and nothing of a process is
//! touched from another thread but through its state (its app's views, lifecycle, stats, workers
//! and children, what the system says of its notifications) and the one end. Dropping every handle
//! ends nothing: a process's thread owns it, and ends it when its `wasi:cli/run` returns, when it
//! traps, when `stop` or a signal ends it, or when its parent ends, and every worker and child with
//! it before its end is told. All of an app's instances run under its span, read its one clock and
//! are frozen by its one lifecycle. Every app's process joins [`Programs`] before its code runs,
//! for what the engine does to all of them at once.

mod activity;
mod child;
mod held;
mod incompatible;
mod instances;
mod limits;
mod programs;
mod runnable;
mod store;
mod worker;

use std::future::{self, Future};
use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use anyhow::{Context as _, Result};
use futures::FutureExt;
use futures::channel::oneshot::{self, Canceled};
use futures::future::{Map, Shared};
use tokio::sync::watch;
use waos_capabilities::ProcessEnvironment;
use waos_capabilities::wit::wasdk::platform::processes::ProcessSignal;
use wasmtime::Engine;
use wasmtime::component::Component;

use crate::BufferKind;
use crate::access::{Days, ProgramAccess, TraceKind, TraceStream, WeakAccess};
use crate::bindings::wasdk::platform::lifecycle::AppExitResponse;
use crate::bindings::wasdk::platform::menus::MenuEntry;
use crate::bindings::wasdk::platform::notifications::Activation;
use crate::bindings::wasdk::platform::views::{RequestId, ViewError, ViewId};
use crate::caption_settings::CaptionSettings;
use crate::clipboard::{PlatformClipboard, ProgramSources};
use crate::clock::Clock;
use crate::compiler::Compiler;
use crate::device::Device;
use crate::engine_time::EngineClock;
use crate::files::HandedFiles;
use crate::gpu::{GpuInstance, InFlight, OpenedDevices, ProgramsAdapter};
use crate::hardware_buffers::UnaskedRead;
use crate::inspection::ProgramStorage;
use crate::lifecycle::{AppLifecycle, AppWork, ExecutionState, Lifecycle, OpenRequest};
use crate::menus::{MenuPlaces, ProgramMenus};
use crate::network::HttpProxy;
use crate::notifications::ProgramNotifications;
use crate::permissions::NothingGranted;
use crate::screens::Screens;
use crate::screenshots::Screenshots;
use crate::service_extensions::ProgramServiceExtensions;
use crate::shell::PlacedView;
use crate::shell::Shell;
use crate::simulated_input::Mouse;
use crate::source_lines::ComponentFile;
use crate::stats::Stats;
use crate::sync::locked;
use crate::system::SystemSettings;
use crate::targets;
use crate::temporary_folders::TemporaryFolder;
use crate::views::host::Compositor;
use crate::views::{ProgramView, ProgramViews, ScreenRefreshes, ViewLayers, Watching};
use crate::workers::ProgramWorkers;
use activity::Activity;
pub(crate) use child::{ChildStart, Inherited, start_child};
pub use held::HeldProgram;
pub(crate) use held::{Hold, hold};
pub use incompatible::IncompatibleProgram;
pub(crate) use instances::ProcessInstances;
pub(crate) use programs::Programs;
use runnable::Runnable;
pub(crate) use worker::start_worker;

/// How a process ended.
#[derive(Clone, Debug)]
pub enum ExitStatus {
    /// It exited with `code`, 0 for success: by calling `exit`, or by its `main` returning, `Ok`
    /// as 0 and `Err` as 1.
    Exited(u32),
    /// A signal its parent sent ended it.
    Signaled(ProcessSignal),
    /// It trapped, or could not run: with an [`IncompatibleProgram`] in the error's chain when it
    /// was built for another version of the interface, and a
    /// [`RoleNotGranted`](crate::RoleNotGranted) when it asks for a role its user did not grant.
    Failed(Arc<anyhow::Error>),
    /// `stop` ended it, or its parent's end did.
    Stopped,
}

/// A running instance of an app's code: the app's own, which WaOS started as the user opened it,
/// or one a process started, its child. Every clone is the same process, and equal to it; two
/// runs of one component are two processes.
#[derive(Clone)]
pub struct Process(Arc<ProcessState>);

impl PartialEq for Process {
    fn eq(&self, other: &Process) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Process {}

/// One process: the app it acts for, and what is its own.
struct ProcessState {
    /// The app it acts for, shared by every process of its tree.
    app: Arc<RunningApp>,
    name: Arc<str>,
    /// The process that started it; none for the one WaOS started as the user opened the app.
    parent: Option<Process>,
    /// Its workers and its children, which end as it does, each counted among its parent's too,
    /// so the app's limit and stats count the whole tree.
    workers: ProgramWorkers,
    /// Whether it was stopped (`SIGSTOP`), until it is continued: its instances run none of their
    /// code, nor do its children's.
    stopped: watch::Sender<bool>,
    /// Ends it with the end given: taken by the first `stop` or ending signal.
    end: Mutex<Option<oneshot::Sender<ExitStatus>>>,
    ended: Ended,
    /// What its every instance runs under, within its parent's.
    span: tracing::Span,
    /// The folders it was handed: what the user hands the app while it runs, for the app's own
    /// process; the folders its parent added, for a child.
    handed: HandedFiles,
}

/// The app a tree of processes acts for, as it runs: what every process of the tree shares.
struct RunningApp {
    views: ProgramViews,
    /// The mouse a tool moves over the app's views as its user would.
    mouse: Mouse,
    lifecycle: Lifecycle,
    /// The engine it runs on, whose epoch a freeze moves so that busy code steps out at once.
    engine: wasmtime::EngineWeak,
    /// The service extensions it serves to a development tool.
    service_extensions: ProgramServiceExtensions,
    /// Its menu bar, as it set it last.
    menus: ProgramMenus,
    /// What the user does to its notifications.
    notifications: ProgramNotifications,
    /// The engine's time, which its views' hardware buffers read.
    clock: EngineClock,
    stats: Arc<Stats>,
    /// Whether any of its instances is in its code now.
    activity: Arc<Activity>,
    /// The devices it opened, which the store tells of.
    devices: Arc<OpenedDevices>,
    /// What it put on the clipboard, asked for its promised forms before the engine ends it.
    sources: ProgramSources,
    /// What of its GPU work is in flight.
    in_flight: Arc<InFlight>,
    /// What its pictures are kept in, as the engine chose.
    hardware_buffers: BufferKind,
    /// The adapter its `request-adapter` gives, as the engine chose.
    programs_adapter: ProgramsAdapter,
    /// Whether it has been warned of reading a hardware buffer it did not ask to read.
    unasked_read: UnaskedRead,
    /// Its access, once its code is linked, held without keeping it: the access holds the
    /// process in turn.
    access: OnceLock<WeakAccess>,
    /// What it sees of this computer's files, as its settings, grants and handed files make them
    /// now, for an inspector.
    storage: ProgramStorage,
}

/// A process's end, as every `ended` resolves with it.
type Ended =
    Shared<Map<oneshot::Receiver<ExitStatus>, fn(Result<ExitStatus, Canceled>) -> ExitStatus>>;

/// What an app's own process is started with, besides its views.
pub(crate) struct AppStart {
    pub(crate) engine: Engine,
    pub(crate) gpu: GpuInstance,
    /// What its pictures are kept in.
    pub(crate) hardware_buffers: BufferKind,
    /// The adapter its `request-adapter` gives.
    pub(crate) programs_adapter: ProgramsAdapter,
    /// What draws the screenshots of the app's views.
    pub(crate) screenshots: Arc<Screenshots>,
    pub(crate) component: Component,
    pub(crate) name: String,
    /// The file its component was loaded from, which a failure is located in.
    pub(crate) file: ComponentFile,
    /// The shell and the device, each the whole the engine keeps once; an empty shell where the
    /// engine had none as the app started.
    pub(crate) shell: Arc<Shell>,
    pub(crate) device: Arc<Device>,
    /// The system's compositor, which makes the app's composition layers, where the shell has
    /// one.
    pub(crate) compositor: Option<Compositor>,
    pub(crate) screens: Screens,
    /// The screens' refreshes the engine waits for, which the app's frames wait on.
    pub(crate) refreshes: ScreenRefreshes,
    pub(crate) settings: SystemSettings,
    /// The user's caption settings, where the system keeps them.
    pub(crate) caption_settings: Option<CaptionSettings>,
    /// The platform's clipboard.
    pub(crate) clipboard: PlatformClipboard,
    /// The shell's places for menus.
    pub(crate) menus: MenuPlaces,
    pub(crate) environment: ProcessEnvironment,
    /// Where its `/tmp` is on the machine, where it has one.
    pub(crate) temporary_folder: Option<PathBuf>,
    /// The days of what apps did, which its summary counts into, where the engine keeps them.
    pub(crate) days: Option<Days>,
    /// The engine's time, which its lifecycle and its hardware buffers read.
    pub(crate) clock: EngineClock,
    /// The proxy its HTTP goes through.
    pub(crate) http_proxy: HttpProxy,
    /// The apps it joins.
    pub(crate) programs: Programs,
    /// What loads the code of the commands its processes start, which their apps' installs
    /// compiled.
    pub(crate) compiler: Compiler,
    /// The layers its views will hold, which its store keeps and its views let go of as they go.
    pub(crate) view_layers: Arc<ViewLayers>,
    /// What holds it before its first instruction, for an app started held.
    pub(crate) hold: Option<Hold>,
    /// Whether it is frozen before its first instruction, where it starts out of sight.
    pub(crate) frozen: bool,
}

/// What a process's thread is handed by whoever made the process: what asks it to end, and what
/// it tells its end with.
struct EndChannels {
    asked: oneshot::Receiver<ExitStatus>,
    told: oneshot::Sender<ExitStatus>,
}

impl Process {
    /// Starts the app's own process on a thread of its own; `temporary`, its `/tmp`, goes once
    /// it, its workers and its children have ended, before its end is told.
    pub(crate) fn start(start: AppStart, temporary: Option<TemporaryFolder>) -> Result<Process> {
        let clock = Clock::start();
        let lifecycle = Lifecycle::new(start.clock.clone());
        let app_views = ProgramViews::new(
            clock,
            lifecycle.clone(),
            start.refreshes.clone(),
            start.clipboard.clone(),
            Arc::clone(&start.screenshots),
            Arc::downgrade(&start.view_layers),
        );
        let stats = Arc::new(Stats::default());
        let handed = HandedFiles::default();
        let storage = ProgramStorage::with_handed(
            start.environment.folders.clone(),
            start.temporary_folder.clone(),
            (start.environment.grants.clone()).unwrap_or_else(|| Arc::new(NothingGranted)),
            handed.clone(),
            start.environment.commands.clone(),
        );
        let app = Arc::new(RunningApp {
            mouse: Mouse::new(app_views.clone()),
            views: app_views,
            menus: ProgramMenus::new(lifecycle.clone()),
            notifications: ProgramNotifications::new(lifecycle.clone()),
            service_extensions: ProgramServiceExtensions::new(lifecycle.clone()),
            lifecycle,
            engine: start.engine.weak(),
            clock: start.clock.clone(),
            stats: Arc::clone(&stats),
            activity: Arc::new(Activity::new()),
            devices: OpenedDevices::new(Arc::clone(&start.gpu)),
            sources: ProgramSources::default(),
            in_flight: InFlight::new(),
            hardware_buffers: start.hardware_buffers,
            programs_adapter: start.programs_adapter,
            unasked_read: UnaskedRead::default(),
            access: OnceLock::new(),
            storage,
        });
        let span = tracing::info_span!(target: targets::PROGRAM, "program", name = %start.name);
        let (process, ends) = Process::new(
            app,
            &start.name,
            None,
            ProgramWorkers::new(stats),
            span,
            handed,
        );
        // Made before its thread starts, so a tool inspecting the app the moment it starts
        // reaches it.
        let access = instances::access_of(&start, &process);
        process.attach_access(&access);
        start.programs.add(&process);
        // Before its thread starts, so none of its code runs: paused already where WaOS is
        // suspended, it is out of sight.
        if start.frozen {
            process.0.app.lifecycle.freeze();
        }
        let on_thread = process.clone();
        let thread_name = format!("program {}", start.name);
        let days = start.days.clone().map(|days| (days, start.name.clone()));
        thread::Builder::new()
            .name(thread_name.clone())
            .spawn(move || {
                let run = store::run(start, on_thread.clone(), access, clock);
                let ending = on_thread.run_to_its_end(run, ends.asked);
                // Its day is kept at its end, by the engine's writer.
                if let Some((days, name)) = days {
                    days.keep_now(&name);
                }
                drop(temporary);
                // Nobody waiting for the end is not an error.
                let _ = ends.told.send(ending);
            })
            .with_context(|| format!("a thread for {thread_name}"))?;
        Ok(process)
    }

    /// A process of `app` named `name`, started by `parent`, its workers and children in
    /// `workers`, its instances under `span`, handed `handed`; and what its thread ends it by.
    fn new(
        app: Arc<RunningApp>,
        name: &str,
        parent: Option<Process>,
        workers: ProgramWorkers,
        span: tracing::Span,
        handed: HandedFiles,
    ) -> (Process, EndChannels) {
        let (end, asked) = oneshot::channel();
        let (told, ended) = oneshot::channel();
        let process = Process(Arc::new(ProcessState {
            app,
            name: Arc::from(name),
            parent,
            workers,
            stopped: watch::Sender::new(false),
            end: Mutex::new(Some(end)),
            ended: ended.map(end_of_thread as fn(_) -> _).shared(),
            span,
            handed,
        }));
        (process, EndChannels { asked, told })
    }

    /// Ends the process with `end`, from any thread: nothing after the first.
    fn end_with(&self, end: ExitStatus) {
        if let Some(asked) = locked(&self.0.end).take() {
            // A process that ended already has nobody to end.
            let _ = asked.send(end);
        }
    }

    /// Acts on `signal`, which its parent sent: a stop freezes the process and its children, code
    /// busy now stepping out at once, until a continue; any other ends it where it stands,
    /// stopped or not, since WebAssembly has no handlers to run.
    pub(crate) fn signal(&self, signal: ProcessSignal) {
        match signal {
            ProcessSignal::Stop => {
                self.0.stopped.send_replace(true);
                if let Some(engine) = self.0.app.engine.upgrade() {
                    engine.increment_epoch();
                }
            }
            ProcessSignal::Continue => {
                self.0.stopped.send_replace(false);
            }
            ending => self.end_with(ExitStatus::Signaled(ending)),
        }
    }

    /// Whether its instances may run their code now: not while its app is frozen, nor while it
    /// or a process above it is stopped.
    fn runnable(&self) -> Runnable {
        let mut stops = Vec::new();
        let mut process = Some(self);
        while let Some(stopped) = process {
            stops.push(stopped.0.stopped.subscribe());
            process = stopped.0.parent.as_ref();
        }
        Runnable::new(&self.0.app.lifecycle, stops)
    }

    /// The process that started it; none for the one WaOS started as the user opened the app.
    pub fn parent(&self) -> Option<&Process> {
        self.0.parent.as_ref()
    }

    /// Its workers and its children.
    pub(crate) fn workers(&self) -> &ProgramWorkers {
        &self.0.workers
    }

    pub fn add_view(&self, request: RequestId, view: PlacedView) -> ProgramView {
        self.0.app.views.add(request, view)
    }

    /// The shell took the view away: its events end, and the app hears of it.
    pub fn remove_view(&self, view: ViewId) {
        self.0.app.views.remove(view);
    }

    /// The shell could not place the view asked for with `request`: the app hears why.
    pub fn view_request_failed(&self, request: RequestId, error: ViewError) {
        self.0.app.views.request_failed(request, error);
    }

    /// A tool watches the app, as `waos run` does while it is attached, until the answer is
    /// dropped: the app's views count as in sight though other windows cover them, so their
    /// frames are served and the app is neither hidden nor frozen for being covered, while a
    /// minimized or hidden window stays out of sight. Nothing is forced: a frame a view waits for
    /// is asked for, and the app hears its state change only as its views' standing changes it.
    pub fn watch(&self) -> Watching {
        self.0.app.views.watch()
    }

    /// The app's service extensions, which a development tool calls: what each answers, and
    /// whether the app serves any now.
    pub fn service_extensions(&self) -> &ProgramServiceExtensions {
        &self.0.app.service_extensions
    }

    /// Asks the app whether it may end: resolves once every stream it opened has answered,
    /// at once when none is open. Cancel if any cancelled, exit otherwise.
    pub fn request_exit(&self) -> impl Future<Output = AppExitResponse> + Send + 'static + use<> {
        self.0.app.lifecycle.request_exit()
    }

    /// Freezes the app, as whoever decides what runs tells it: none of its code runs from now
    /// on, code busy now stepping out at once, until [`unfreeze`](Self::unfreeze), or until it
    /// comes in sight, since an app on screen draws; nothing for an app in sight. While
    /// something it does keeps it running (sound it plays that is audible, a recording, a camera,
    /// a request it has yet to answer, as to end or to close a view) it runs, and is frozen again
    /// once that is over. What tells it has taken is [`frozen`](Self::frozen).
    pub fn freeze(&self) {
        self.0.app.lifecycle.freeze();
        if self.0.app.lifecycle.is_frozen()
            && let Some(engine) = self.0.app.engine.upgrade()
        {
            engine.increment_epoch();
        }
    }

    /// Unfreezes the app: it runs from now on, drawing nothing while WaOS is suspended.
    pub fn unfreeze(&self) {
        self.0.app.lifecycle.unfreeze();
    }

    /// How the app stands in sight now, by the engine's clock: its lifecycle state, how long
    /// it has held it, and how long it has been out of sight. What whoever decides its freeze
    /// reads, with what keeps it running.
    pub fn lifecycle(&self) -> AppLifecycle {
        self.0.app.lifecycle.read()
    }

    /// What keeps the app running now (sound it plays that is audible, a recording, a
    /// camera, a request it has yet to answer), and how long ago the last of it went, by the
    /// engine's clock.
    pub fn work(&self) -> AppWork {
        self.0.app.lifecycle.work()
    }

    /// Ends the process, from any thread, its store, workers and children with it. The app's own
    /// process is first asked for every form its copy on the clipboard still promises, files
    /// aside, which is kept for later pastes, as a flush asks, and ends where it stands once each
    /// is given or has timed out. Nothing after the first call.
    pub fn stop(&self) {
        self.end_with(ExitStatus::Stopped);
    }

    /// Whether the process has ended.
    pub(crate) fn has_ended(&self) -> bool {
        self.0.ended.peek().is_some()
    }

    /// How the process ended, once it has. Any number of times; each resolves with the same end.
    /// Dropping it stops nothing.
    pub fn wait(&self) -> impl Future<Output = ExitStatus> + Send + 'static + use<> {
        self.0.ended.clone()
    }

    /// The user opened `request`'s files and links with the app: every stream of its open
    /// requests hears it, or, while none is open, as before the app has started listening,
    /// the next one it opens; the app unfrozen until it has read it. Each file is mounted
    /// writable at its own path as the app reads the request, and kept among its mounts as a
    /// pick is.
    pub fn open_requested(&self, request: OpenRequest) {
        self.0.app.lifecycle.open_requested(request);
    }

    /// The user did `activation` to one of the app's notifications, at launch or while it
    /// runs: every stream of its activations hears it, or, while none is open, as before the
    /// program has started listening, the next one it opens; the app unfrozen until it has read
    /// it.
    pub fn notification_activated(&self, activation: Activation) {
        self.0.app.notifications.activated(activation);
    }

    /// The menu bar the app set last, whole; none while it has set none, and then the
    /// platform's standard one is its own. What the shell shows where it shows this app's.
    pub fn menu_bar(&self) -> Option<Arc<[MenuEntry]>> {
        self.0.app.menus.bar()
    }

    /// The user chose the item `id` in the app's menu bar: every stream of its choices hears
    /// it, the app unfrozen until it has handled it.
    pub fn menu_chosen(&self, id: u32) {
        self.0.app.menus.chosen(id);
    }

    /// What the app it acts for has cost so far, its every process's and worker's cost among it.
    pub fn stats(&self) -> &Stats {
        &self.0.app.stats
    }

    /// Its name: its app's, for the app's own process, and its command's, for a child.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// What the app does with `kind` from now on, live, for as long as the stream is held:
    /// none once it and every use it held have ended.
    pub fn trace(&self, kind: TraceKind) -> Option<TraceStream> {
        let access = self.0.app.access.get()?.upgrade()?;
        Some(access.subscribe(kind))
    }

    /// What the app uses now, as `wasdk:inspect` says it, and each change from then on,
    /// until it and every use it made have ended; none once that has happened.
    pub fn active_uses(
        &self,
    ) -> Option<(
        Vec<crate::inspection::bindings::wasdk::inspect::active_uses::ActiveUse>,
        futures::stream::BoxStream<
            'static,
            crate::inspection::bindings::wasdk::inspect::active_uses::ActiveUseChange,
        >,
    )> {
        use futures::StreamExt;
        let access = self.0.app.access.get()?.upgrade()?;
        let (now, changes) = access.subscribe_active_uses();
        let now = now
            .into_iter()
            .map(crate::inspection::active_use_of)
            .collect();
        Some((
            now,
            changes.map(crate::inspection::active_use_change_of).boxed(),
        ))
    }

    /// What its pictures are kept in, as the engine chose.
    pub(crate) fn hardware_buffers(&self) -> BufferKind {
        self.0.app.hardware_buffers
    }

    /// The adapter its `request-adapter` gives, as the engine chose.
    pub(crate) fn programs_adapter(&self) -> &ProgramsAdapter {
        &self.0.app.programs_adapter
    }

    /// Its access, from its start on.
    pub(crate) fn attach_access(&self, access: &ProgramAccess) {
        // Attached once, as it starts.
        let _ = self.0.app.access.set(access.downgrade());
    }

    /// The folders it was handed, which every instance of it mounts: what the user handed the
    /// app, for its own process, and what its parent added, for a child.
    pub(crate) fn handed(&self) -> HandedFiles {
        self.0.handed.clone()
    }

    /// What it sees of this computer's files now, as its settings, grants and handed files make
    /// them, for an inspector.
    pub fn storage(&self) -> ProgramStorage {
        self.0.app.storage.clone()
    }

    /// Now on the app's clock, in nanoseconds: what the app's `wasi:clocks` read, and what
    /// its views' pointer and key events are stamped on, as `ProgramView::now` reads it.
    pub fn now(&self) -> u64 {
        self.0.app.views.now()
    }

    /// The views the app has now, in the order they arrived: what a tool numbers its windows
    /// by.
    pub fn views(&self) -> Vec<ProgramView> {
        self.0.app.views.views()
    }

    /// The app's own mouse, which a tool that drives the app moves over its views as the
    /// app's user moves theirs; a tool's keys go through [`Keyboard`](crate::Keyboard), which
    /// needs only the view.
    pub fn mouse(&self) -> &Mouse {
        &self.0.app.mouse
    }

    pub(crate) fn program_views(&self) -> &ProgramViews {
        &self.0.app.views
    }

    /// The app's lifecycle itself, which the engine's parts start work on and read the
    /// execution state of.
    pub(crate) fn lifecycle_handle(&self) -> &Lifecycle {
        &self.0.app.lifecycle
    }

    pub(crate) fn menus(&self) -> &ProgramMenus {
        &self.0.app.menus
    }

    pub(crate) fn notifications(&self) -> &ProgramNotifications {
        &self.0.app.notifications
    }

    pub(crate) fn engine_clock(&self) -> &EngineClock {
        &self.0.app.clock
    }

    pub(crate) fn shared_stats(&self) -> Arc<Stats> {
        Arc::clone(&self.0.app.stats)
    }

    pub(crate) fn sources(&self) -> &ProgramSources {
        &self.0.app.sources
    }

    pub(crate) fn devices(&self) -> &Arc<OpenedDevices> {
        &self.0.app.devices
    }

    /// What warns it, once, of reading a hardware buffer it did not ask to read.
    pub(crate) fn unasked_read(&self) -> &UnaskedRead {
        &self.0.app.unasked_read
    }

    pub(crate) fn in_flight(&self) -> &Arc<InFlight> {
        &self.0.app.in_flight
    }

    /// Resolves once the app is frozen and none of its instances is in its code, at once
    /// while that is so: from then on nothing of it runs until it is unfrozen. Code busy when a
    /// freeze takes again, as the last thing keeping it running goes, steps out at the next epoch
    /// tick. What a test waits on to see an app frozen.
    pub fn frozen(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let mut execution_state = self.0.app.lifecycle.execution_state();
        let activity = Arc::clone(&self.0.app.activity);
        async move {
            // A lifecycle gone is an app gone, which runs nothing.
            let frozen = |state: &ExecutionState| *state == ExecutionState::Frozen;
            let _ = execution_state.wait_for(frozen).await;
            activity.idle().await;
        }
    }

    /// Resolves once the app is not running its code at this moment, each of its instances
    /// frozen, waiting in a host call or ended, and none of its GPU work is in flight. It says
    /// nothing of the next moment: what keeps an app from running again is its freeze. What
    /// a test waits on to see an app at rest, rather than watching it for a while.
    pub fn idle(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let idle = self.0.app.activity.idle();
        let gpu_work_done = self.gpu_work_done();
        async move {
            idle.await;
            gpu_work_done.await;
        }
    }

    /// Resolves once none of the app's GPU work is in flight: every device it opened is
    /// waited for, and that wait is over with the frames it presented. For an app that
    /// submits no more, as none does while WaOS is suspended, what is on the GPU then is all
    /// there is.
    pub(crate) fn gpu_work_done(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let devices = Arc::clone(&self.0.app.devices);
        let in_flight = Arc::clone(&self.0.app.in_flight);
        async move {
            devices.wait_for_all(&in_flight);
            in_flight.none().await;
        }
    }
}

/// The process's thread ended without saying how: it panicked.
fn end_of_thread(end: Result<ExitStatus, Canceled>) -> ExitStatus {
    end.unwrap_or_else(|Canceled| {
        ExitStatus::Failed(Arc::new(anyhow::anyhow!(
            "the process's thread ended without saying how"
        )))
    })
}

impl Process {
    /// Runs `run`, the process's main instance, to the process's end on this thread: on a
    /// single-threaded runtime of its own, so a process that blocks stalls itself and nobody else,
    /// until it ends, `asked` ends it or its parent ends; then ends its workers and children, and
    /// answers once they have ended. The run reports into the app's activity while it is polled.
    fn run_to_its_end(
        &self,
        run: impl Future<Output = ExitStatus> + Send,
        asked: oneshot::Receiver<ExitStatus>,
    ) -> ExitStatus {
        let _entered = self.0.span.enter();
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => return ExitStatus::Failed(Arc::new(error.into())),
        };
        runtime.block_on(async {
            let end = self.run_until_ended(run, asked).await;
            self.0.workers.end_all().await;
            end
        })
    }

    /// Runs the main instance until it ends, `asked` ends it, or its parent ends. The app's own
    /// process, asked to end, gives first what its copy on the clipboard promises.
    async fn run_until_ended(
        &self,
        run: impl Future<Output = ExitStatus> + Send,
        asked: oneshot::Receiver<ExitStatus>,
    ) -> ExitStatus {
        let runnable = self.runnable();
        let mut run = pin!(self.0.app.activity.watch(run, &runnable));
        let parent_ending = self.parent_ending();
        let end = tokio::select! {
            end = &mut run => return end,
            end = end_asked(asked) => end,
            () = parent_ending => return ExitStatus::Stopped,
        };
        if self.0.parent.is_some() {
            return end;
        }
        // The app runs on while it gives what it promised.
        tokio::select! {
            end = run => end,
            () = self.0.app.sources.keep_promised() => end,
        }
    }

    /// Resolves once its parent is ending; never for the app's own process.
    fn parent_ending(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let ending = self
            .0
            .parent
            .as_ref()
            .map(|parent| parent.0.workers.ending());
        async move {
            match ending {
                Some(ending) => ending.await,
                None => future::pending().await,
            }
        }
    }
}

/// The end asked of a process; never once every handle is dropped instead.
async fn end_asked(asked: oneshot::Receiver<ExitStatus>) -> ExitStatus {
    match asked.await {
        Ok(end) => end,
        Err(Canceled) => future::pending().await,
    }
}
