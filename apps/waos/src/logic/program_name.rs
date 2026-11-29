//! A program's name as its user knows it: an installed program's name, which its package gives,
//! else what it runs as, as a program `waos` sends runs under its id.

use waos::packages::InstalledProgram;
use waos_engine::AppInstance;
use waos_package::ProgramId;

/// `program`'s name: its name where it is installed, as `installed` answers the app installed under
/// an id, else what it runs as.
pub(crate) fn program_name(
    program: &AppInstance,
    installed: impl FnOnce(&ProgramId) -> Option<InstalledProgram>,
) -> String {
    name_of(program.name(), installed)
}

/// The name of the program that runs as `runs_as`: its name where it is installed, as `installed`
/// answers the app installed under an id, else `runs_as`.
pub(crate) fn name_of(
    runs_as: &str,
    installed: impl FnOnce(&ProgramId) -> Option<InstalledProgram>,
) -> String {
    let installed = runs_as
        .parse::<ProgramId>()
        .ok()
        .and_then(|id| installed(&id));
    match installed {
        Some(installed) => installed.name(),
        None => runs_as.to_owned(),
    }
}
