//! What the user lets each app use ([`WaOSSettings`]): the global settings and each app's own, a
//! change to either, the questions being asked now, and the machines and sound outputs a setting
//! chooses among.

use std::sync::Arc;

use crate::services::permissions::{AppSettings, AskedQuestion, GlobalSettings, SettingsError};
use tokio::sync::watch;
use waos_capabilities::ChangedFuture;
use waos_engine::{AudioOutput, MachineChoice};
use waos_package::ProgramId;

use crate::Services;

/// WaOS's calls about what the user lets each app use.
pub struct WaOSSettings {
    pub(crate) waos: Arc<Services>,
}

impl WaOSSettings {
    /// The settings every app follows until the user sets its own.
    pub fn global(&self) -> Result<GlobalSettings, SettingsError> {
        self.waos.permissions.global_settings()
    }

    /// Changes the global settings as `change` does; every app without its own hears it. The days
    /// of an app whose record it turns off go.
    pub fn change_global(
        &self,
        change: impl FnOnce(&mut GlobalSettings),
    ) -> Result<(), SettingsError> {
        self.waos.permissions.change_global_settings(change)?;
        self.waos.audit_log.forget_unrecorded();
        Ok(())
    }

    /// The app's own settings, each the global one until the user sets it: those of an app
    /// installed, run, or set before either.
    pub fn of(&self, app: &ProgramId) -> Result<AppSettings, SettingsError> {
        self.waos.permissions.app_settings(app)
    }

    /// Changes the app's own settings as `change` does, installed or not yet; the app hears it. An
    /// app being removed is refused, since its settings go with it. Its days go where the change
    /// turns its record off.
    pub fn change(
        &self,
        app: &ProgramId,
        change: impl FnOnce(&mut AppSettings),
    ) -> Result<(), SettingsError> {
        let removing = self.waos.packages.removing();
        let being_removed = |app: &ProgramId| removing.borrow().contains(app);
        (self.waos.permissions).change_app_settings(app, being_removed, change)?;
        self.waos.audit_log.forget_unrecorded();
        Ok(())
    }

    /// Resolves at the next change of any settings, the global ones or an app's own.
    pub fn changes(&self) -> ChangedFuture {
        self.waos.permissions.changed()
    }

    /// The questions being asked of the user now, in the order asked, and each change of them
    /// from now on.
    pub fn asking(&self) -> watch::Receiver<Vec<AskedQuestion>> {
        self.waos.permissions.asking()
    }

    /// The machines this computer's providers offer the apps, as the user knows them.
    pub fn machines_offered(&self) -> Vec<MachineChoice> {
        self.waos.environments.machines_offered()
    }

    /// The sound outputs this computer offers the apps, as the user knows them; none without
    /// sound devices.
    pub fn outputs_offered(&self) -> Vec<AudioOutput> {
        self.waos.environments.outputs_offered()
    }
}

#[cfg(test)]
mod tests;
