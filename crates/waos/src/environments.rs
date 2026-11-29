//! What each app runs with: the machines its user may pick from, made once and shared; what the
//! user lets it use, its permissions, read live; and its own folders, which app storage keeps.
//! The sound outputs its user picks from are the device's. A program is the one its id names,
//! whether the library opened it or `waos launch` started it, a development install under its
//! development id: it has its own settings over the global ones, and its own `/data` and `/cache`.

use std::sync::Arc;

use waos_capabilities::Machines;
use waos_engine::{AudioDevices, AudioOutput, MachineChoice, ProgramEnvironment};
use waos_package::ProgramId;
use waos_services::app_storage::AppStorage;
use waos_services::permissions::Permissions;

/// The environments the app's programs run in.
pub struct AppEnvironments {
    /// The providers of the machines every program's user may pick from.
    machines: Vec<Arc<dyn Machines>>,
    /// The device's sound devices, whose outputs the user picks from; none for no sound.
    audio: Option<Arc<dyn AudioDevices>>,
    permissions: Permissions,
    storage: AppStorage,
}

impl AppEnvironments {
    /// Environments with `machines` to pick from, `audio` as the device's sound devices,
    /// `permissions`, and the apps' own folders in `storage`.
    pub fn new(
        machines: Vec<Arc<dyn Machines>>,
        audio: Option<Arc<dyn AudioDevices>>,
        permissions: Permissions,
        storage: AppStorage,
    ) -> Arc<AppEnvironments> {
        Arc::new(AppEnvironments {
            machines,
            audio,
            permissions,
            storage,
        })
    }

    /// What the program `id` runs with: its settings, and its own folders, made at its first
    /// run; folders that cannot be made refuse the run.
    pub fn of(&self, id: &ProgramId) -> std::io::Result<ProgramEnvironment> {
        Ok(ProgramEnvironment {
            grants: Some(self.permissions.of(id)),
            folders: Some(self.storage.folders(id)?),
            machines: self.machines.clone(),
            ..ProgramEnvironment::default()
        })
    }

    /// The sound outputs this computer offers the programs, as the user knows them; none without
    /// sound devices.
    pub fn outputs_offered(&self) -> Vec<AudioOutput> {
        self.audio
            .as_ref()
            .map(|devices| devices.outputs())
            .unwrap_or_default()
    }

    /// The machines the providers offer the programs, as the user knows them.
    pub fn machines_offered(&self) -> Vec<MachineChoice> {
        self.machines
            .iter()
            .flat_map(|machines| machines.offered())
            .collect()
    }
}
