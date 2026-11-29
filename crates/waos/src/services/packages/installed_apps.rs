//! What the activity record reads of the package manager's record of what is installed
//! ([`InstalledApps`]): whether an app is installed, so a day is kept only of one that is.
//!
//! The invariant: the package manager's record is the truth of what exists; a reader keeps no
//! list of its own.

use waos_package::ProgramId;

use super::PackageManager;

/// What the activity record reads of the package manager's record, as [`PackageManager`] gives
/// it, or a test's stand-in.
pub trait InstalledApps: Send + Sync {
    /// Whether the app `id` is installed.
    fn is_installed(&self, id: &ProgramId) -> bool;
}

impl InstalledApps for PackageManager {
    fn is_installed(&self, id: &ProgramId) -> bool {
        self.installed_program(id).is_some()
    }
}
