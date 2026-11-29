//! A program's name as its user knows it: an installed program's name, which its package gives,
//! else what it runs as, as a program `waos` sends runs under its id.

use waos_engine::AppInstance;
use waos_package::ProgramId;

use super::app_management::AppManagement;

/// `program`'s name: its name where `apps` has it installed, else what it runs as.
pub(crate) fn program_name(apps: &dyn AppManagement, program: &AppInstance) -> String {
    name_of(apps, program.name())
}

/// The name of the program that runs as `runs_as`: its name where `apps` has it installed, else
/// `runs_as`.
pub(crate) fn name_of(apps: &dyn AppManagement, runs_as: &str) -> String {
    let installed = runs_as
        .parse::<ProgramId>()
        .ok()
        .and_then(|id| apps.installed_app(&id));
    match installed {
        Some(installed) => installed.name(),
        None => runs_as.to_owned(),
    }
}
