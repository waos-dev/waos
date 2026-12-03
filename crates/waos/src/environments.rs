//! What each app runs with: the machines its user may pick from, made once and shared; what the
//! user lets it use, its permissions, read live; its own folders, which app storage keeps; and the
//! installed apps' commands at `/bin`, which the package manager keeps, read live.
//! The sound outputs its user picks from are the device's. A program is the one its id names,
//! whether the library opened it or `waos launch` started it, a development install under its
//! development id: it has its own settings over the global ones, and its own `/data` and `/cache`.

use std::sync::Arc;

use crate::services::app_storage::AppStorage;
use crate::services::permissions::Permissions;
use waos_capabilities::{InstalledCommands, Machines};
use waos_engine::{AudioOutput, Engine, MachineChoice, ProcessEnvironment};
use waos_package::ProgramId;

/// The environments the app's programs run in.
pub struct AppEnvironments {
    /// The providers of the machines every program's user may pick from.
    machines: Vec<Arc<dyn Machines>>,
    /// The engine, whose device's sound outputs the user picks from.
    engine: Arc<Engine>,
    permissions: Permissions,
    storage: AppStorage,
    commands: Arc<dyn InstalledCommands>,
}

impl AppEnvironments {
    /// Environments with `machines` to pick from, the sound outputs of `engine`'s device,
    /// `permissions`, the apps' own folders in `storage`, and the installed `commands`.
    pub fn new(
        machines: Vec<Arc<dyn Machines>>,
        engine: Arc<Engine>,
        permissions: Permissions,
        storage: AppStorage,
        commands: Arc<dyn InstalledCommands>,
    ) -> Arc<AppEnvironments> {
        Arc::new(AppEnvironments {
            machines,
            engine,
            permissions,
            storage,
            commands,
        })
    }

    /// What the program `id`, which its user knows as `name`, runs with: its settings, and its
    /// own folders, made at its first run; folders that cannot be made refuse the run.
    pub fn of(&self, id: &ProgramId, name: &str) -> std::io::Result<ProcessEnvironment> {
        Ok(ProcessEnvironment {
            grants: Some(self.permissions.of(id, name)),
            folders: Some(self.storage.folders(id)?),
            machines: self.machines.clone(),
            commands: Some(Arc::clone(&self.commands)),
            ..ProcessEnvironment::default()
        })
    }

    /// The sound outputs the device offers the programs, as the user knows them; none without
    /// sound devices.
    pub fn outputs_offered(&self) -> Vec<AudioOutput> {
        self.engine.audio_outputs()
    }

    /// The machines the providers offer the programs, as the user knows them.
    pub fn machines_offered(&self) -> Vec<MachineChoice> {
        self.machines
            .iter()
            .flat_map(|machines| machines.offered())
            .collect()
    }
}
