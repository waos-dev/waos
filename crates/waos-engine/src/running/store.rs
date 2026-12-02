//! A program's store, one per instance of its code: what its imports read and write while it
//! runs, and the run itself, from linking and instantiation to the return of `wasi:cli/run` in
//! the main instance and in a process, and to the end of everything `worker-entry.run` started in
//! a worker.
//!
//! The invariant: every interface is served from the store's data through the view trait of
//! the module that serves it, and the store's own business (its limits, its fuel, the epoch
//! tick that reads the fuel) is here and nowhere else.

use std::future;
use std::sync::Arc;

use waos_capabilities::Role;
use waos_gpu_host::{GpuCtx, GpuCtxView};
use wasmtime::component::{HasData, Linker, ResourceTable};
use wasmtime::{AsContext, Engine, Store, StoreLimitsBuilder, UpdateDeadline};
use wasmtime_wasi::{I32Exit, WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

use super::instances::{ProgramInstances, UserSide};
use super::limits::Limits;
use super::process::Started;
use super::worker::WorkerRun;
use super::{AppInstance, ExitStatus, ProgramStart};
use crate::access::ProgramAccess;
use crate::audio::ProgramAudio;
use crate::audio::host::{AudioCtx, AudioCtxView};
use crate::bindings::wasdk::platform::processes::StartError;
use crate::bindings::wasdk::platform::workers::WorkerError;
use crate::cameras::host::{CamerasCtx, CamerasCtxView};
use crate::cameras::{CameraShells, ProgramCameras};
use crate::caption_settings::CaptionSettings;
use crate::caption_settings::host::{CaptionSettingsCtx, CaptionSettingsCtxView};
use crate::clipboard::ProgramClipboard;
use crate::clipboard::host::{ClipboardCtx, ClipboardCtxView};
use crate::clock::Clock;
use crate::file_dialogs::host::{FileDialogsCtx, FileDialogsCtxView};
use crate::file_watching::host::{FileWatchingCtx, FileWatchingCtxView};
use crate::files::mount_host::{MountsCtx, MountsCtxView};
use crate::files::{FilesCtx, FilesCtxView};
use crate::files::{HandedFiles, Picks, ProgramFiles};
use crate::fonts::ProgramFonts;
use crate::fonts::host::{FontsCtx, FontsCtxView};
use crate::gpu::{self, GpuInstance, OpenedDevices};
use crate::gpu_interop::host::{GpuInteropCtx, GpuInteropCtxView};
use crate::hardware_buffers::Canvases;
use crate::hardware_buffers::host::{HardwareBuffersCtx, HardwareBuffersCtxView};
use crate::image_codecs::host::{ImageCodecsCtx, ImageCodecsCtxView};
use crate::inspection::host::{InspectCtx, InspectCtxView};
use crate::lifecycle::host::{LifecycleCtx, LifecycleCtxView};
use crate::machines::ProgramMachines;
use crate::machines::host::{MachinesCtx, MachinesCtxView};
use crate::media_assets::host::{MediaAssetsCtx, MediaAssetsCtxView};
use crate::media_players::host::{MediaPlayersCtx, MediaPlayersCtxView};
use crate::menus::MenuPlaces;
use crate::menus::host::{MenusCtx, MenusCtxView};
use crate::network::host::{NetworkCtx, NetworkCtxView};
use crate::network::{ProgramHttp, ProgramNetwork};
use crate::notifications::host::{NotificationsCtx, NotificationsCtxView};
use crate::opener::LinkSchemes;
use crate::opener::host::{OpenerCtx, OpenerCtxView};
use crate::part::{DevicePart, ShellPart};
use crate::permissions::host::{PermissionsCtx, PermissionsCtxView};
use crate::permissions::{ProgramPermissions, ProgramSystemPermissions};
use crate::processes::ProcessStart;
use crate::processes::host::{ProcessesCtx, ProcessesCtxView};
use crate::roles;
use crate::screens::Screens;
use crate::screens::host::{ScreensCtx, ScreensCtxView};
use crate::service_extensions::host::{ServiceExtensionsCtx, ServiceExtensionsCtxView};
use crate::shell::{
    DeviceGpus, DeviceImageCodecs, DeviceMediaAssets, DeviceMediaPlayers, DeviceOpener,
    DeviceVideoFrameReaders, ShellFileDialogs, ShellNotifications, ViewPlacement,
};
use crate::source_lines::{self, ComponentFile};
use crate::stream::{Forwarded, stream_of};
use crate::system::SystemSettings;
use crate::system::host::{SystemCtx, SystemCtxView};
use crate::targets;
use crate::trust::host::{TrustCtx, TrustCtxView};
use crate::video_decoders::host::{VideoDecodersCtx, VideoDecodersCtxView};
use crate::video_frames::host::{VideoFramesCtx, VideoFramesCtxView};
use crate::views::ViewLayers;
use crate::views::host::Compositor;
use crate::views::host::{ViewsCtx, ViewsCtxView};
use crate::wasi;
use crate::windows::host::{WindowsCtx, WindowsCtxView};
use crate::workers::host::{WorkersCtx, WorkersCtxView};
use crate::workers::{ProgramWorkers, WorkerEnd};

/// How many instances and how many memories one store may have. Its memory grows as far as
/// wasm lets it.
const INSTANCE_LIMIT: usize = 32;
const MEMORY_COUNT_LIMIT: usize = 32;

/// How often a program yields to its runtime, in fuel: where a stop takes it. A yield costs
/// far more than the fuel between two of them at a small interval: at 100,000 a program's own
/// compute ran six times slower than with none, and at this one within a tenth of it, a stop
/// still taken within a millisecond (measured).
const YIELD_INTERVAL: u64 = 10_000_000;

/// Runs the program to its end: instantiates it in a store of its own and calls its
/// `wasi:cli/run`.
pub(super) async fn run(
    start: ProgramStart,
    program: AppInstance,
    access: ProgramAccess,
    clock: Clock,
) -> ExitStatus {
    let file = start.file.clone();
    match run_in_store(start, program, access, clock).await {
        Ok(Ok(returned)) => ExitStatus::Returned(returned),
        Ok(Err(trap)) | Err(trap) => end_of_error(trap, &file),
    }
}

async fn run_in_store(
    mut start: ProgramStart,
    program: AppInstance,
    access: ProgramAccess,
    clock: Clock,
) -> wasmtime::Result<wasmtime::Result<Result<(), ()>>> {
    if let Some(hold) = start.hold.take() {
        hold.wait().await;
    }
    let roles = roles::asked_for(&start.component, &start.engine);
    roles::check(&roles, &access).await?;
    let linker = linker(&start.engine, &roles)?;
    let (instances, user_side) = ProgramInstances::link(start, &linker, program, access, clock)?;
    let instances = Arc::new(instances);
    let mut store = store(&instances, user_side, InstanceRole::Main);
    arm(&mut store)?;
    let instance = instances.linked.instantiate_async(&mut store).await?;
    let entry = instances.entry.load(&mut store, &instance)?;
    store
        .run_concurrent(async move |store| entry.call_run(store).await)
        .await
}

/// Runs a worker to its end: instantiates the program's code in a store of its own, without the
/// user's side, and calls its `worker-entry.run`, which says whether it takes the entry; then
/// goes on until everything the call started has finished. What `run` answered, the worker's
/// messages, crosses to the instance that started it as it is written.
pub(super) async fn run_worker(instances: &Arc<ProgramInstances>, run: WorkerRun) -> WorkerEnd {
    let entry = run.entry.clone();
    match run_worker_in_store(instances, run).await {
        Ok(()) => Ok(()),
        Err(error) => worker_end_of_error(&entry, error, &instances.file),
    }
}

async fn run_worker_in_store(
    instances: &Arc<ProgramInstances>,
    run: WorkerRun,
) -> wasmtime::Result<()> {
    let WorkerRun {
        entry,
        inbox,
        outbox,
        accept,
    } = run;
    let Some(worker_entry) = &instances.worker_entry else {
        let refused = WorkerError::Refused("the program's code has no workers".to_owned());
        let _ = accept.send(Err(refused));
        return Ok(());
    };
    let mut store = store(instances, UserSide::none(), InstanceRole::Worker);
    arm(&mut store)?;
    let instance = instances.linked.instantiate_async(&mut store).await?;
    let worker_entry = worker_entry.load(&mut store, &instance)?;
    store
        .run_concurrent(async move |accessor| -> wasmtime::Result<()> {
            let inbox = accessor.with(|access| {
                stream_of(access, inbox, |_: &mut StoreData, message| Ok(message))
            })?;
            match worker_entry.call_run(accessor, entry, inbox).await? {
                Err(refused) => {
                    let _ = accept.send(Err(refused));
                }
                Ok(messages) => {
                    accessor
                        .with(|mut access| messages.pipe(&mut access, Forwarded::new(outbox)))?;
                    let _ = accept.send(Ok(()));
                    future::poll_fn(|cx| accessor.poll_no_interesting_tasks(cx)).await;
                }
            }
            Ok(())
        })
        .await?
}

/// A worker that exited with 0 ended well, one that exited with another code or trapped
/// failed, said in the log with its backtrace, located in the program's source (`file`).
fn worker_end_of_error(entry: &str, error: wasmtime::Error, file: &ComponentFile) -> WorkerEnd {
    match error.downcast_ref::<I32Exit>() {
        Some(I32Exit(0)) => Ok(()),
        Some(I32Exit(code)) => Err(format!("the worker exited with {code}")),
        None => {
            let error = source_lines::located(error.into(), file);
            tracing::warn!(target: targets::PROGRAM, "the worker at {entry} failed: {error:?}");
            Err(format!("{error:?}"))
        }
    }
}

/// The instances of a process `starter`'s instance starts, as `start` says: its command's code
/// linked to every interface a program may import, no role's among them, since a process holds
/// none.
pub(super) fn process_instances(
    starter: &ProgramInstances,
    start: ProcessStart,
    stopped: tokio::sync::watch::Receiver<bool>,
    workers: ProgramWorkers,
) -> wasmtime::Result<ProgramInstances> {
    let linker = linker(&starter.engine, &[])?;
    starter.of_process(start, &linker, stopped, workers)
}

/// Runs a process to its end: instantiates its command's code in a store of its own, without the
/// user's side, tells `started` it is about to run, and calls its `wasi:cli/run`. How it ended,
/// as a machine's command says it: the code it exited with, 1 for a run that reported failure, and
/// a trap as an abort, `ABRT`, said in the log with its backtrace.
pub(super) async fn run_process(
    instances: &Arc<ProgramInstances>,
    started: Started,
) -> waos_capabilities::ExitStatus {
    use waos_capabilities::ExitStatus as Status;
    match run_process_in_store(instances, started).await {
        Ok(Ok(Ok(()))) => Status::Exited(0),
        Ok(Ok(Err(()))) => Status::Exited(1),
        Ok(Err(error)) | Err(error) => match error.downcast_ref::<I32Exit>() {
            Some(I32Exit(code)) => Status::Exited(code.cast_unsigned()),
            None => {
                let error = source_lines::located(error.into(), &instances.file);
                tracing::warn!(target: targets::PROGRAM, "the process failed: {error:?}");
                Status::Signaled("ABRT".to_owned())
            }
        },
    }
}

async fn run_process_in_store(
    instances: &Arc<ProgramInstances>,
    started: Started,
) -> wasmtime::Result<wasmtime::Result<Result<(), ()>>> {
    let mut store = store(instances, UserSide::none(), InstanceRole::Process);
    arm(&mut store)?;
    let instance = match instances.linked.instantiate_async(&mut store).await {
        Ok(instance) => instance,
        Err(error) => {
            let _ = started.send(Err(StartError::Failed(format!("{error:#}"))));
            return Err(error);
        }
    };
    let entry = instances.entry.load(&mut store, &instance)?;
    // Nobody waiting for the start is not an error: the process runs on.
    let _ = started.send(Ok(()));
    store
        .run_concurrent(async move |store| entry.call_run(store).await)
        .await
}

/// A program that exited with a code returned, with 0 for success; anything else failed, its
/// backtrace located in the program's source (`file`).
fn end_of_error(error: wasmtime::Error, file: &ComponentFile) -> ExitStatus {
    match error.downcast_ref::<I32Exit>() {
        Some(I32Exit(0)) => ExitStatus::Returned(Ok(())),
        Some(I32Exit(_)) => ExitStatus::Returned(Err(())),
        None => ExitStatus::Failed(Arc::new(source_lines::located(error.into(), file))),
    }
}

/// Every interface a program may import, each served by its module, and the interfaces of each
/// role it holds, `held`.
fn linker(engine: &Engine, held: &[Role]) -> wasmtime::Result<Linker<StoreData>> {
    let mut linker = Linker::<StoreData>::new(engine);
    wasi::add_to_linker(&mut linker)?;
    crate::files::p3::add_to_linker(&mut linker)?;
    crate::network::host::add_to_linker(&mut linker)?;
    wasmtime_wasi_http::p3::add_to_linker(&mut linker)?;
    waos_gpu_host::add_to_linker(&mut linker)?;
    crate::views::host::add_to_linker(&mut linker)?;
    crate::windows::host::add_to_linker(&mut linker)?;
    crate::screens::host::add_to_linker(&mut linker)?;
    crate::system::host::add_to_linker(&mut linker)?;
    crate::caption_settings::host::add_to_linker(&mut linker)?;
    crate::lifecycle::host::add_to_linker(&mut linker)?;
    crate::service_extensions::host::add_to_linker(&mut linker)?;
    crate::fonts::host::add_to_linker(&mut linker)?;
    crate::permissions::host::add_to_linker(&mut linker)?;
    crate::trust::host::add_to_linker(&mut linker)?;
    crate::clipboard::host::add_to_linker(&mut linker)?;
    crate::menus::host::add_to_linker(&mut linker)?;
    crate::audio::host::add_to_linker(&mut linker)?;
    crate::file_dialogs::host::add_to_linker(&mut linker)?;
    crate::opener::host::add_to_linker(&mut linker)?;
    crate::notifications::host::add_to_linker(&mut linker)?;
    crate::machines::host::add_to_linker(&mut linker)?;
    crate::file_watching::host::add_to_linker(&mut linker)?;
    crate::files::mount_host::add_to_linker(&mut linker)?;
    crate::hardware_buffers::host::add_to_linker(&mut linker)?;
    crate::gpu_interop::host::add_to_linker(&mut linker)?;
    crate::video_frames::host::add_to_linker(&mut linker)?;
    crate::video_decoders::host::add_to_linker(&mut linker)?;
    crate::media_players::host::add_to_linker(&mut linker)?;
    crate::media_assets::host::add_to_linker(&mut linker)?;
    crate::image_codecs::host::add_to_linker(&mut linker)?;
    crate::cameras::host::add_to_linker(&mut linker)?;
    crate::workers::host::add_to_linker(&mut linker)?;
    crate::processes::host::add_to_linker(&mut linker)?;
    if held.contains(&Role::Inspector) {
        crate::inspection::host::add_to_linker(&mut linker)?;
    }
    Ok(linker)
}

/// Which of its program's instances a store is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InstanceRole {
    /// The one `wasi:cli/run` runs in, which hears the platform's questions to the program.
    Main,
    /// One `worker-entry.run` runs in.
    Worker,
    /// The one a process's `wasi:cli/run` runs in, which hears none of the program's questions.
    Process,
}

/// A store of `instances`' program, with its limits in force, its user's side `user_side`.
pub(super) fn store(
    instances: &Arc<ProgramInstances>,
    user_side: UserSide,
    role: InstanceRole,
) -> Store<StoreData> {
    let mut store = Store::new(&instances.engine, store_data(instances, user_side, role));
    store.limiter(|data| &mut data.limits);
    store
}

/// What one instance's imports read and write: the program's state, shared with its other
/// instances, the user's side given it, and its limits counted into the program's stats.
fn store_data(
    instances: &Arc<ProgramInstances>,
    user_side: UserSide,
    role: InstanceRole,
) -> StoreData {
    let program = &instances.program;
    let environment = &instances.environment;
    let limits = StoreLimitsBuilder::new()
        .instances(INSTANCE_LIMIT)
        .memories(MEMORY_COUNT_LIMIT)
        .build();
    let access = &instances.access_of(role);
    let handed = instances.handed.clone();
    let mounted = handed.clone();
    let picks = Picks::new(handed.clone(), access.clone());
    let files = ProgramFiles::new(
        environment.folders.as_ref(),
        instances.temporary_folder.as_deref(),
        access.clone(),
        handed.clone(),
    );
    let network = ProgramNetwork::new(access.clone());
    let clipboard = ProgramClipboard::new(
        user_side.clipboard,
        access.clone(),
        program.program_views().clone(),
        program.sources().clone(),
        handed,
    );
    let links = LinkSchemes::new(access.clone());
    let machines = ProgramMachines::new(
        environment.machines.clone(),
        access.clone(),
        user_side.machine_picker,
        (program.clone(), instances.commands.clone()),
    )
    .with_added(instances.added_machines.clone());
    let system_permissions =
        ProgramSystemPermissions::new(instances.system_permissions.clone(), program.clone());
    let permissions = ProgramPermissions::new(access.clone(), system_permissions.clone());
    let recordings_shown = user_side.recordings_shown;
    let audio = ProgramAudio::new(
        user_side.audio,
        user_side.audio_output_picker,
        access.clone(),
        recordings_shown,
        program,
    );
    let cameras = ProgramCameras::new(
        CameraShells {
            system: user_side.cameras,
            simulated: user_side.simulated_cameras,
        },
        access.clone(),
        recordings_shown,
        program.lifecycle_handle().clone(),
    );
    StoreData {
        handed: mounted,
        table: ResourceTable::new(),
        wasi: wasi::context(
            wasi::Invocation {
                name: &instances.name,
                arguments: &environment.arguments,
                variables: &environment.variables,
                working_directory: instances.working_directory.as_deref(),
                input: instances.input.clone(),
                output: environment.output.clone(),
            },
            instances.clock,
            network.access(),
            instances.temporary_folder.is_some(),
        ),
        gpu: Arc::clone(&instances.gpu),
        canvases: Canvases::default(),
        view_layers: user_side.view_layers,
        devices: Arc::clone(program.devices()),
        limits: Limits::new(limits, program.shared_stats()),
        program: program.clone(),
        role,
        placement: user_side.placement,
        compositor: user_side.compositor,
        screens: instances.screens.clone(),
        settings: instances.settings.clone(),
        caption_settings: instances.caption_settings.clone(),
        fonts: ProgramFonts::new(instances.fonts.clone()),
        files,
        http: ProgramHttp::new(network.clone(), instances.http_proxy),
        http_ctx: WasiHttpCtx::new(),
        network,
        permissions,
        clipboard,
        menus: user_side.menus,
        audio,
        file_dialogs: user_side.file_dialogs,
        picks,
        system_permissions,
        opener: user_side.opener,
        links,
        notifications: user_side.notifications,
        media_players: user_side.media_players,
        media_assets: instances.media_assets.clone(),
        image_codecs: instances.image_codecs.clone(),
        video_frame_readers: user_side.video_frame_readers,
        gpus: user_side.gpus,
        cameras,
        machines,
        access: access.clone(),
        instances: Arc::clone(instances),
    }
}

/// Arms the store's fuel and its epoch tick, at which the fuel it burned since the last tick is
/// counted into the program's stats, and an instance that may not run, its program frozen or its
/// process stopped, stops until it may.
pub(super) fn arm(store: &mut Store<StoreData>) -> wasmtime::Result<()> {
    let stats = store.data().program.shared_stats();
    let runnable = store.data().instances.runnable.clone();
    store.set_fuel(u64::MAX)?;
    store.fuel_async_yield_interval(Some(YIELD_INTERVAL))?;
    // A tick is where the fuel is read and where a freeze stops the program, not a deadline it
    // can miss: the next one is armed each time.
    store.set_epoch_deadline(1);
    let mut counted = 0;
    store.epoch_deadline_callback(move |store| {
        let burned = u64::MAX - store.as_context().get_fuel()?;
        stats.fuel_burned(burned - counted);
        counted = burned;
        // A frozen program, or a stopped process, steps out of its code here: its thread does
        // not come back in (`activity`).
        Ok(if !runnable.may_run() {
            UpdateDeadline::Yield(1)
        } else {
            UpdateDeadline::Continue(1)
        })
    });
    Ok(())
}

/// Everything one instance's imports read and write.
pub(crate) struct StoreData {
    table: ResourceTable,
    wasi: WasiCtx,
    /// The instance the program's devices are opened on: the engine's one.
    gpu: GpuInstance,
    /// The canvases its views are drawn into, one per view the program took a context on.
    canvases: Canvases,
    /// The layers each of its views holds beneath its picture, as it set them last: the one
    /// strong hold on them, so they go with the store.
    view_layers: Arc<ViewLayers>,
    /// The devices the program opened, told of each, shared with the program's handle for the
    /// wait on them all.
    devices: Arc<OpenedDevices>,
    limits: Limits,
    program: AppInstance,
    role: InstanceRole,
    /// What places the program's views; none in an instance that has none.
    placement: Option<ShellPart<dyn ViewPlacement>>,
    /// The system's compositor, which makes its composition layers, where the shell has one.
    compositor: Option<Compositor>,
    screens: Screens,
    settings: SystemSettings,
    /// The user's caption settings, where the system keeps them.
    caption_settings: Option<CaptionSettings>,
    /// The fonts it was given, with the ids of the faces it was handed and the glyphs it drew.
    fonts: ProgramFonts,
    /// Its files: its own folders and its grants' mounts.
    files: ProgramFiles,
    /// What it was handed for its run, and the folders it mounted itself, which its files mount.
    handed: HandedFiles,
    /// What it may reach of the network, and the addresses its lookups answered, which serves
    /// its lookups and its sockets.
    network: ProgramNetwork,
    /// Its HTTP requests, checked by the same network; and `wasi:http`'s own state.
    http: ProgramHttp,
    http_ctx: WasiHttpCtx,
    /// What the user lets it use, and what asks the user.
    permissions: ProgramPermissions,
    /// The platform's clipboard, as the program reaches it.
    clipboard: ProgramClipboard,
    /// The shell's places for menus.
    menus: MenuPlaces,
    /// Its sound: the devices it was given, the outputs picked for it and its microphones.
    audio: ProgramAudio,
    /// The shell's file dialogs, where it has them; and where their picks are mounted, and the
    /// files the user opens with the program.
    file_dialogs: Option<ShellPart<dyn ShellFileDialogs>>,
    picks: Picks,
    /// What the system itself allows of what the user allowed the program, asked as the user
    /// picks a file or folder for it.
    system_permissions: ProgramSystemPermissions,
    /// The system's opener, where the shell has one, and which links the program may open.
    opener: Option<DevicePart<dyn DeviceOpener>>,
    links: LinkSchemes,
    /// The system's notifications, where the shell has them.
    notifications: Option<ShellPart<dyn ShellNotifications>>,
    /// The system's players, where the shell has them.
    media_players: Option<DevicePart<dyn DeviceMediaPlayers>>,
    /// The system's reading of media without playing it, where the shell has one.
    media_assets: Option<DevicePart<dyn DeviceMediaAssets>>,
    /// The system's image codecs, where the shell has them.
    image_codecs: Option<DevicePart<dyn DeviceImageCodecs>>,
    /// The system's frame readers, where the shell has them.
    video_frame_readers: Option<DevicePart<dyn DeviceVideoFrameReaders>>,
    /// The system's GPUs, where the shell has them, whose video decoders a program's device asks
    /// for.
    gpus: Option<DevicePart<dyn DeviceGpus>>,
    /// The system's cameras, where the shell has them and can show them used, and the sessions it
    /// holds.
    cameras: ProgramCameras,
    /// The machines its user picked for it, and what picks another.
    machines: ProgramMachines,
    /// What every instance of the program is made from, which holds its capabilities for the
    /// run: each is already where it is served from, its output in `wasi`, its fonts in `fonts`,
    /// its folders in `files`, its grants in `files` and `network` and, for every other
    /// capability, its access, here, its sound devices in `audio`, its machines' providers in
    /// `machines`. A new worker is made from it too.
    /// Where every guarded use this instance makes is decided and told, as its program's.
    access: ProgramAccess,
    instances: Arc<ProgramInstances>,
}

impl HasData for StoreData {
    type Data<'a> = &'a mut StoreData;
}

impl WasiView for StoreData {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl GpuCtxView for StoreData {
    fn gpu_ctx(&mut self) -> GpuCtx<'_> {
        GpuCtx {
            instance: &self.gpu,
            table: &mut self.table,
            adapters: Some(self.program.programs_adapter()),
            device_opener: gpu::device_opener(self.program.hardware_buffers()),
            submissions: Some(self.program.lifecycle_handle()),
            devices: Some(self.devices.as_ref()),
        }
    }
}

impl ViewsCtxView for StoreData {
    fn views_ctx(&mut self) -> ViewsCtx<'_> {
        ViewsCtx {
            table: &mut self.table,
            program: &self.program,
            screens: &self.screens,
            placement: self.placement.as_deref(),
            compositor: self.compositor.as_ref(),
            gpu: &self.gpu,
            canvases: &self.canvases,
            layers: &self.view_layers,
        }
    }
}

impl WindowsCtxView for StoreData {
    fn windows_ctx(&mut self) -> WindowsCtx<'_> {
        WindowsCtx {
            table: &mut self.table,
        }
    }
}

impl ScreensCtxView for StoreData {
    fn screens_ctx(&mut self) -> ScreensCtx<'_> {
        ScreensCtx {
            table: &mut self.table,
            screens: &self.screens,
        }
    }
}

impl CaptionSettingsCtxView for StoreData {
    fn caption_settings_ctx(&mut self) -> CaptionSettingsCtx<'_> {
        CaptionSettingsCtx {
            table: &mut self.table,
            settings: self.caption_settings.as_ref(),
        }
    }
}

impl SystemCtxView for StoreData {
    fn system_ctx(&mut self) -> SystemCtx<'_> {
        SystemCtx {
            settings: &self.settings,
        }
    }
}

impl FontsCtxView for StoreData {
    fn fonts_ctx(&mut self) -> FontsCtx<'_> {
        FontsCtx {
            table: &mut self.table,
            fonts: &mut self.fonts,
        }
    }
}

impl FilesCtxView for StoreData {
    fn files_ctx(&mut self) -> FilesCtx<'_> {
        FilesCtx {
            table: &mut self.table,
            files: &mut self.files,
        }
    }
}

impl WasiHttpView for StoreData {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http_ctx,
            table: &mut self.table,
            hooks: &mut self.http,
        }
    }
}

impl NetworkCtxView for StoreData {
    fn network_ctx(&mut self) -> NetworkCtx<'_> {
        NetworkCtx {
            network: &self.network,
            table: &mut self.table,
        }
    }
}

impl PermissionsCtxView for StoreData {
    fn permissions_ctx(&mut self) -> PermissionsCtx<'_> {
        PermissionsCtx {
            table: &mut self.table,
            permissions: &self.permissions,
        }
    }
}

impl TrustCtxView for StoreData {
    fn trust_ctx(&mut self) -> TrustCtx<'_> {
        TrustCtx {
            table: &mut self.table,
        }
    }
}

impl ClipboardCtxView for StoreData {
    fn clipboard_ctx(&mut self) -> ClipboardCtx<'_> {
        ClipboardCtx {
            table: &mut self.table,
            clipboard: &self.clipboard,
            files: &mut self.files,
            lifecycle: self.program.lifecycle_handle(),
        }
    }
}

impl MenusCtxView for StoreData {
    fn menus_ctx(&mut self) -> MenusCtx<'_> {
        MenusCtx {
            table: &mut self.table,
            program: &self.program,
            places: &self.menus,
        }
    }
}

impl AudioCtxView for StoreData {
    fn audio_ctx(&mut self) -> AudioCtx<'_> {
        AudioCtx {
            table: &mut self.table,
            audio: &self.audio,
            permissions: &self.permissions,
        }
    }
}

impl FileDialogsCtxView for StoreData {
    fn file_dialogs_ctx(&mut self) -> FileDialogsCtx<'_> {
        FileDialogsCtx {
            table: &mut self.table,
            program: &self.program,
            dialogs: self.file_dialogs.as_ref(),
            files: &mut self.files,
            picks: &self.picks,
            system_permissions: &self.system_permissions,
        }
    }
}

impl OpenerCtxView for StoreData {
    fn opener_ctx(&mut self) -> OpenerCtx<'_> {
        OpenerCtx {
            table: &mut self.table,
            program: &self.program,
            opener: self.opener.as_ref(),
            files: &mut self.files,
            links: &self.links,
        }
    }
}

impl NotificationsCtxView for StoreData {
    fn notifications_ctx(&mut self) -> NotificationsCtx<'_> {
        NotificationsCtx {
            table: &mut self.table,
            program: &self.program,
            notifications: self.notifications.as_ref(),
            access: &self.access,
        }
    }
}

impl InspectCtxView for StoreData {
    fn inspect_ctx(&mut self) -> InspectCtx<'_> {
        InspectCtx {
            table: &mut self.table,
            reach: &self.instances.inspector_reach,
        }
    }
}

impl MachinesCtxView for StoreData {
    fn machines_ctx(&mut self) -> MachinesCtx<'_> {
        MachinesCtx {
            table: &mut self.table,
            machines: &self.machines,
        }
    }
}

impl MountsCtxView for StoreData {
    fn mounts_ctx(&mut self) -> MountsCtx<'_> {
        MountsCtx {
            table: &mut self.table,
            handed: &self.handed,
        }
    }
}

impl FileWatchingCtxView for StoreData {
    fn file_watching_ctx(&mut self) -> FileWatchingCtx<'_> {
        FileWatchingCtx {
            table: &mut self.table,
            access: &self.access,
        }
    }
}

impl MediaPlayersCtxView for StoreData {
    fn media_players_ctx(&mut self) -> MediaPlayersCtx<'_> {
        MediaPlayersCtx {
            table: &mut self.table,
            program: &self.program,
            media_players: self.media_players.as_ref(),
            files: &mut self.files,
            network: &self.network,
        }
    }
}

impl MediaAssetsCtxView for StoreData {
    fn media_assets_ctx(&mut self) -> MediaAssetsCtx<'_> {
        MediaAssetsCtx {
            table: &mut self.table,
            program: &self.program,
            media_assets: self.media_assets.as_ref(),
            files: &mut self.files,
            network: &self.network,
        }
    }
}

impl ImageCodecsCtxView for StoreData {
    fn image_codecs_ctx(&mut self) -> ImageCodecsCtx<'_> {
        ImageCodecsCtx {
            table: &mut self.table,
            program: &self.program,
            image_codecs: self.image_codecs.as_ref(),
            files: &mut self.files,
            gpu: &self.gpu,
        }
    }
}

impl CamerasCtxView for StoreData {
    fn cameras_ctx(&mut self) -> CamerasCtx<'_> {
        CamerasCtx {
            table: &mut self.table,
            program: &self.program,
            cameras: &self.cameras,
            permissions: &self.permissions,
        }
    }
}

impl VideoFramesCtxView for StoreData {
    fn video_frames_ctx(&mut self) -> VideoFramesCtx<'_> {
        VideoFramesCtx {
            table: &mut self.table,
            readers: self.video_frame_readers.as_ref(),
            clock: self.program.program_views().clock(),
        }
    }
}

impl VideoDecodersCtxView for StoreData {
    fn video_decoders_ctx(&mut self) -> VideoDecodersCtx<'_> {
        VideoDecodersCtx {
            table: &mut self.table,
            gpu: &self.gpu,
            gpus: self.gpus.as_ref(),
        }
    }
}

impl HardwareBuffersCtxView for StoreData {
    fn hardware_buffers_ctx(&mut self) -> HardwareBuffersCtx<'_> {
        HardwareBuffersCtx {
            table: &mut self.table,
            gpu: &self.gpu,
            program: &self.program,
        }
    }
}

impl GpuInteropCtxView for StoreData {
    fn gpu_interop_ctx(&mut self) -> GpuInteropCtx<'_> {
        GpuInteropCtx {
            table: &mut self.table,
            gpu: &self.gpu,
        }
    }
}

impl WorkersCtxView for StoreData {
    fn workers_ctx(&mut self) -> WorkersCtx<'_> {
        WorkersCtx {
            table: &mut self.table,
            instances: &self.instances,
        }
    }
}

impl ProcessesCtxView for StoreData {
    fn processes_ctx(&mut self) -> ProcessesCtx<'_> {
        ProcessesCtx {
            table: &mut self.table,
            instances: &self.instances,
        }
    }
}

impl ServiceExtensionsCtxView for StoreData {
    fn service_extensions_ctx(&mut self) -> ServiceExtensionsCtx<'_> {
        ServiceExtensionsCtx {
            table: &mut self.table,
            extensions: self.program.service_extensions(),
            hears_calls: self.role == InstanceRole::Main,
        }
    }
}

impl LifecycleCtxView for StoreData {
    fn lifecycle_ctx(&mut self) -> LifecycleCtx<'_> {
        LifecycleCtx {
            table: &mut self.table,
            lifecycle: self.program.lifecycle_handle(),
            picks: &self.picks,
            hears_requests: self.role == InstanceRole::Main,
        }
    }
}
