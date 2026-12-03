//! What every instance of one process is made from: its code, linked once, and what serves its
//! IO side, which its main instance and each of its workers share ([`ProcessInstances`]); and, for
//! the app's own process, the user's side, the shell's parts that show the app, hear its user or
//! ask its user, which its main instance alone reaches ([`UserSide`]). A child's are made from its
//! parent's ([`ProcessInstances::of_child`]): its command's code, and only what its parent added
//! and the kinds of its parent's things it was given whole, under its parent's access.
//!
//! The invariant: what one instance's store holds of its process's state is the process's own,
//! shared by every instance of it (its access, through which its grants are read, the files handed
//! to it, its clock, its app's lifecycle and stats through `process`), so a worker reaches what its
//! process reaches, and a child what it was added and its parent's folders, variables, grants and
//! machines only where it was given each; and a store made without the user's side answers each interface of it as a platform
//! without it does.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use waos_capabilities::valo_fontmgr::FontManager;
use waos_capabilities::{AudioDevices, ProcessEnvironment};
use wasmtime::Engine;
use wasmtime::component::{Component, InstancePre};

use super::runnable::Runnable;
use super::{AppStart, ChildStart, IncompatibleProgram, Inherited, Process};
use crate::access::{KeptIn, ProgramAccess, ShownRecordings};
use crate::bindings::exports::wasdk::platform::worker_entry;
use crate::bindings::exports::wasi::cli::run;
use crate::caption_settings::CaptionSettings;
use crate::clipboard::PlatformClipboard;
use crate::clock::Clock;
use crate::compiler::Compiler;
use crate::files::{HandedFiles, Namespace};
use crate::gpu::GpuInstance;
use crate::inspection::host::InspectorReach;
use crate::machines::{HeldMachines, StartedCommands};
use crate::menus::MenuPlaces;
use crate::network::HttpProxy;
use crate::part::{DevicePart, ShellPart};
use crate::permissions::NothingGranted;
use crate::screens::Screens;
use crate::shell::{
    DeviceCameras, DeviceGpus, DeviceImageCodecs, DeviceMediaAssets, DeviceMediaPlayers,
    DeviceOpener, DeviceVideoFrameReaders, ShellAudioOutputPicker, ShellFileDialogs,
    ShellMachinePicker, ShellNotifications, ShellSystemPermissions, ViewPlacement,
};
use crate::source_lines::ComponentFile;
use crate::system::SystemSettings;
use crate::views::ViewLayers;
use crate::views::host::Compositor;
use crate::wasi::{self, StandardInput};

/// One process's instances: its code, linked once to every interface, and what each instance's
/// IO side is served from.
pub(crate) struct ProcessInstances {
    pub(super) engine: Engine,
    pub(super) linked: InstancePre<super::store::StoreData>,
    /// Where the program's `wasi:cli/run` is.
    pub(super) entry: run::GuestIndices,
    /// Where its `worker-entry` is; none where its code exports none, and has no workers.
    pub(super) worker_entry: Option<worker_entry::GuestIndices>,
    pub(super) gpu: GpuInstance,
    pub(super) name: String,
    /// The file its component was loaded from, which a worker's failure is located in.
    pub(super) file: ComponentFile,
    pub(super) system_permissions: Option<ShellPart<dyn ShellSystemPermissions>>,
    /// The machine's installed fonts, which every instance reads.
    pub(super) fonts: Option<DevicePart<dyn FontManager>>,
    pub(super) screens: Screens,
    pub(super) settings: SystemSettings,
    pub(super) caption_settings: Option<CaptionSettings>,
    pub(super) media_assets: Option<DevicePart<dyn DeviceMediaAssets>>,
    pub(super) image_codecs: Option<DevicePart<dyn DeviceImageCodecs>>,
    pub(crate) environment: ProcessEnvironment,
    /// Every guarded use of the program, whichever instance makes it: its grants, or nothing
    /// granted where its environment gives none.
    pub(super) access: ProgramAccess,
    /// What it sees of the programs while it holds the inspector role.
    pub(super) inspector_reach: InspectorReach,
    pub(super) http_proxy: HttpProxy,
    /// The files the user pastes, picks and opens the program with during its run, mounted for
    /// every instance: those picked through its grants where they keep them.
    pub(super) handed: HandedFiles,
    /// The commands every instance started on machines, which end as the program does.
    pub(super) commands: StartedCommands,
    /// How many workers and processes of the app have started, which numbers each as its
    /// instance: one count for the app, shared by every process of its tree.
    instances_started: Arc<AtomicU32>,
    /// The folders it sees beside those handed to it: its app's own and its grants', for the
    /// app's own process; for a child, its parent's where it was given them.
    pub(super) namespace: Namespace,
    pub(super) clock: Clock,
    pub(crate) process: Process,
    /// Whether its instances may run their code: not while the app is frozen, nor while their
    /// process or one above it is stopped.
    pub(super) runnable: Runnable,
    /// What it reads from its standard input: nothing for the app's own process, what its parent
    /// gave a child.
    pub(super) input: StandardInput,
    /// The folder it starts in, where its parent set one.
    pub(super) working_directory: Option<String>,
    /// The machines it holds: its grants', for the app's own process; for a child, what its
    /// parent added, and its parent's where it was given them.
    pub(super) held_machines: HeldMachines,
    /// What loads the code of the commands it starts, which their apps' installs compiled.
    pub(crate) compiler: Compiler,
}

impl ProcessInstances {
    /// The app's own process, `start` naming it, its code linked by `linker`, its uses decided
    /// through `access`, and its user's side apart: an [`IncompatibleProgram`] when one of its
    /// imports is not there in that shape.
    pub(super) fn link(
        start: AppStart,
        linker: &wasmtime::component::Linker<super::store::StoreData>,
        process: Process,
        access: ProgramAccess,
        clock: Clock,
    ) -> wasmtime::Result<(ProcessInstances, UserSide)> {
        let linked = link(linker, &start.component)?;
        let entry = run::GuestIndices::new(&linked)?;
        let worker_entry = worker_entry::GuestIndices::new(&linked).ok();
        let inspector_reach = InspectorReach {
            programs: start.environment.inspected.clone(),
            running: start.programs.clone(),
            days: start.days.clone(),
            commands: start.environment.commands.clone(),
            access: access.clone(),
        };
        let (shell, device) = (&start.shell, &start.device);
        let runnable = process.runnable();
        let user_side = UserSide {
            placement: ShellPart::of(shell, |shell| Some(&*shell.views)),
            compositor: start.compositor,
            clipboard: start.clipboard,
            menus: start.menus,
            audio: DevicePart::of(device, |device| device.audio.as_deref()),
            audio_output_picker: ShellPart::of(shell, |shell| shell.audio_output_picker.as_deref()),
            recordings_shown: shell.recording_indicator.is_some(),
            file_dialogs: ShellPart::of(shell, |shell| shell.file_dialogs.as_deref()),
            opener: DevicePart::of(device, |device| device.opener.as_deref()),
            notifications: ShellPart::of(shell, |shell| shell.notifications.as_deref()),
            media_players: DevicePart::of(device, |device| device.media_players.as_deref()),
            video_frame_readers: DevicePart::of(device, |device| {
                device.video_frame_readers.as_deref()
            }),
            gpus: DevicePart::of(device, |device| device.gpus.as_deref()),
            cameras: DevicePart::of(device, |device| device.cameras.as_deref()),
            simulated_cameras: DevicePart::of(device, |device| device.simulated_cameras.as_deref()),
            machine_picker: ShellPart::of(shell, |shell| shell.machine_picker.as_deref()),
            view_layers: start.view_layers,
        };
        let namespace = Namespace::new(
            start.environment.folders.clone(),
            start.temporary_folder,
            access.clone_grants(),
        );
        let held_machines = HeldMachines::kept_by(access.clone_grants());
        let instances = ProcessInstances {
            engine: start.engine,
            linked,
            entry,
            worker_entry,
            gpu: start.gpu,
            name: start.name,
            file: start.file,
            system_permissions: ShellPart::of(shell, |shell| shell.system_permissions.as_deref()),
            fonts: DevicePart::of(device, |device| device.fonts.as_deref()),
            screens: start.screens,
            settings: start.settings,
            caption_settings: start.caption_settings,
            media_assets: DevicePart::of(device, |device| device.media_assets.as_deref()),
            image_codecs: DevicePart::of(device, |device| device.image_codecs.as_deref()),
            environment: start.environment,
            access,
            inspector_reach,
            http_proxy: start.http_proxy,
            handed: process.handed(),
            commands: StartedCommands::default(),
            instances_started: Arc::default(),
            namespace,
            clock,
            process,
            runnable,
            input: StandardInput::none(),
            working_directory: None,
            held_machines,
            compiler: start.compiler,
        };
        Ok((instances, user_side))
    }

    /// The instances of `child`, which this process started, `start` saying what its command is
    /// and what it was added, its code linked by `linker`: an [`IncompatibleProgram`] when one of
    /// its imports is not there in that shape. It joins this process's access, deciding by
    /// nothing granted unless it was given this process's grants; and it sees this process's
    /// folders, reads its variables and holds its machines only where it was given them.
    pub(super) fn of_child(
        &self,
        start: ChildStart,
        linker: &wasmtime::component::Linker<super::store::StoreData>,
        child: Process,
    ) -> wasmtime::Result<ProcessInstances> {
        let linked = link(linker, &start.component)?;
        let entry = run::GuestIndices::new(&linked)?;
        let worker_entry = worker_entry::GuestIndices::new(&linked).ok();
        let inherited = start.inherited;
        let access = if inherited.grants {
            self.access.clone()
        } else {
            self.access.deciding_by(Arc::new(NothingGranted))
        };
        let namespace = self.namespace_of_child(inherited);
        let held_machines = if inherited.machines {
            self.held_machines.clone()
        } else {
            HeldMachines::kept_by(Arc::new(NothingGranted))
        };
        let parents_variables = inherited.variables.then(|| self.variables());
        let environment = ProcessEnvironment {
            output: Some(start.output),
            grants: Some(access.clone_grants()),
            folders: None,
            machines: self.environment.machines.clone(),
            variables: variables_of_child(parents_variables.unwrap_or_default(), start.variables),
            arguments: start.arguments,
            inspected: None,
            commands: self.environment.commands.clone(),
        };
        Ok(ProcessInstances {
            engine: self.engine.clone(),
            linked,
            entry,
            worker_entry,
            gpu: Arc::clone(&self.gpu),
            name: start.name,
            file: start.file,
            system_permissions: self.system_permissions.clone(),
            fonts: self.fonts.clone(),
            screens: self.screens.clone(),
            settings: self.settings.clone(),
            caption_settings: self.caption_settings.clone(),
            media_assets: self.media_assets.clone(),
            image_codecs: self.image_codecs.clone(),
            environment,
            inspector_reach: self.inspector_reach.clone(),
            access,
            http_proxy: self.http_proxy,
            handed: start.folders,
            commands: self.commands.clone(),
            instances_started: Arc::clone(&self.instances_started),
            namespace,
            clock: self.clock,
            runnable: child.runnable(),
            process: child,
            input: start.input,
            working_directory: start.working_directory,
            held_machines: held_machines.with_added(start.machines),
            compiler: self.compiler.clone(),
        })
    }

    /// The folders a child of this process sees of its own: all of them, shared, where
    /// `inherited` gives it them; none otherwise.
    pub(crate) fn namespace_of_child(&self, inherited: Inherited) -> Namespace {
        if inherited.folders {
            self.namespace.shared_with_child(&self.handed)
        } else {
            Namespace::empty(Arc::new(NothingGranted))
        }
    }

    /// The app's access for an instance of `role`: the app's main one's, 0, or the next worker's
    /// or child's, numbered from 1 as they start.
    pub(super) fn access_of(&self, role: super::store::InstanceRole) -> ProgramAccess {
        match role {
            super::store::InstanceRole::Main => self.access.for_instance(0),
            super::store::InstanceRole::Worker | super::store::InstanceRole::Child => {
                let started = self.instances_started.fetch_add(1, Ordering::Relaxed) + 1;
                self.access.for_instance(started)
            }
        }
    }

    /// Whether the process has a `/tmp`.
    pub(super) fn has_temporary_folder(&self) -> bool {
        self.namespace.has_temporary_folder(&self.handed)
    }

    /// The variables the process reads: the standard ones under those it was given.
    fn variables(&self) -> Vec<(String, String)> {
        wasi::environment(&self.environment.variables, self.has_temporary_folder())
    }

    /// Whether the process's code has workers: whether it exports `worker-entry`.
    pub(crate) fn has_workers(&self) -> bool {
        self.worker_entry.is_some()
    }
}

/// A child's variables: `inherited`, its parent's where it was given them, under those its parent
/// `set`, which win.
fn variables_of_child(
    inherited: Vec<(String, String)>,
    set: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let is_set = |name: &str| set.iter().any(|(set, _)| set == name);
    let mut variables: Vec<_> = (inherited.into_iter())
        .filter(|(name, _)| !is_set(name))
        .collect();
    variables.extend(set);
    variables
}

/// The access of the app `start` names: its grants, or nothing granted where its environment
/// gives none, its recordings shown by the shell's indicator, where the shell has one, and its
/// days kept by the engine's audit log under its name, where the engine has one. Made before the
/// app is linked, so what its start asks is told.
pub(super) fn access_of(start: &AppStart, program: &Process) -> ProgramAccess {
    let grants = start
        .environment
        .grants
        .clone()
        .unwrap_or_else(|| Arc::new(NothingGranted));
    let shown = ShellPart::of(&start.shell, |shell| shell.recording_indicator.as_deref()).map(
        |indicator| ShownRecordings {
            indicator,
            program: program.clone(),
        },
    );
    let kept = start.days.as_ref().map(|days| KeptIn {
        days: days.clone(),
        program: program.name().to_owned(),
    });
    ProgramAccess::of(grants, shown, kept)
}

/// `component` linked to what `linker` serves, before anything of it runs: an
/// [`IncompatibleProgram`] when one of its imports is not there in that shape.
fn link(
    linker: &wasmtime::component::Linker<super::store::StoreData>,
    component: &Component,
) -> wasmtime::Result<InstancePre<super::store::StoreData>> {
    linker
        .instantiate_pre(component)
        .map_err(|link_error| wasmtime::Error::new(IncompatibleProgram::new(&link_error)))
}

/// What a program's main instance alone reaches: the shell's parts that show the program, hear
/// its user or ask its user. Each is none where the shell has none, and all are none in a worker.
pub(crate) struct UserSide {
    /// What places the program's views, and so whether the instance has them.
    pub(super) placement: Option<ShellPart<dyn ViewPlacement>>,
    pub(super) compositor: Option<Compositor>,
    pub(super) clipboard: PlatformClipboard,
    pub(super) menus: MenuPlaces,
    /// The sound devices its graph plays on and records from.
    pub(super) audio: Option<DevicePart<dyn AudioDevices>>,
    pub(super) audio_output_picker: Option<ShellPart<dyn ShellAudioOutputPicker>>,
    /// Whether the shell can show that the program records, without which it records nothing.
    pub(super) recordings_shown: bool,
    pub(super) file_dialogs: Option<ShellPart<dyn ShellFileDialogs>>,
    pub(super) opener: Option<DevicePart<dyn DeviceOpener>>,
    pub(super) notifications: Option<ShellPart<dyn ShellNotifications>>,
    pub(super) media_players: Option<DevicePart<dyn DeviceMediaPlayers>>,
    pub(super) video_frame_readers: Option<DevicePart<dyn DeviceVideoFrameReaders>>,
    pub(super) gpus: Option<DevicePart<dyn DeviceGpus>>,
    pub(super) cameras: Option<DevicePart<dyn DeviceCameras>>,
    pub(super) simulated_cameras: Option<DevicePart<dyn DeviceCameras>>,
    pub(super) machine_picker: Option<ShellPart<dyn ShellMachinePicker>>,
    /// The layers its views will hold, which its store keeps and its views let go of as they go.
    pub(super) view_layers: Arc<ViewLayers>,
}

impl UserSide {
    /// The user's side of a worker: none of it, each part as a shell without it.
    pub(super) fn none() -> UserSide {
        UserSide {
            placement: None,
            compositor: None,
            clipboard: PlatformClipboard::new(None),
            menus: MenuPlaces::none(),
            audio: None,
            audio_output_picker: None,
            recordings_shown: false,
            file_dialogs: None,
            opener: None,
            notifications: None,
            media_players: None,
            video_frame_readers: None,
            gpus: None,
            cameras: None,
            simulated_cameras: None,
            machine_picker: None,
            view_layers: Arc::default(),
        }
    }
}
