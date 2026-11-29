//! What each app did ([`WaOSActivity`]), as its settings page and the library's apps used most
//! lately read it; and WaOS's audit log, as the engine is handed it ([`WaOSAuditLog`]), which
//! keeps an app's days in the activity record only while the app is recorded.

use std::sync::Arc;

use waos_capabilities::AuditLog;
use waos_engine::AuditDay;
use waos_package::ProgramId;

use crate::Services;
use crate::services::activity::ActivityRecord;
use crate::services::packages::PackageManager;
use crate::services::permissions::Permissions;

/// WaOS's calls about what each app did.
pub struct WaOSActivity {
    pub(crate) waos: Arc<Services>,
}

impl WaOSActivity {
    /// The days kept of what `app` did, newest first, today's as counted now.
    pub fn days_of(&self, app: &ProgramId) -> Vec<AuditDay> {
        self.waos.engine.days_of(app.as_str())
    }
}

/// WaOS's audit log, as the engine is handed it, as [`EngineCompiler`](crate::EngineCompiler) is
/// the engine's compiler as the package manager is handed it: the days the engine counts are kept
/// in the activity record of an app recorded, one installed whose user keeps a record of it, a
/// rule that spans what is installed and what the user lets each app do. Made with the services
/// it reads, before the engine, so the engine's last days, kept as WaOS shuts down, reach it.
pub(crate) struct WaOSAuditLog {
    activity: ActivityRecord,
    packages: Arc<PackageManager>,
    permissions: Permissions,
}

impl WaOSAuditLog {
    /// The audit log over `activity`, of the apps `packages` installs that `permissions` record.
    pub(crate) fn new(
        activity: ActivityRecord,
        packages: Arc<PackageManager>,
        permissions: Permissions,
    ) -> WaOSAuditLog {
        WaOSAuditLog {
            activity,
            packages,
            permissions,
        }
    }

    /// Forgets what is kept of every app no longer recorded: as WaOS starts, and as the user turns
    /// a record off.
    pub(crate) fn forget_unrecorded(&self) {
        self.activity.forget_unrecorded(|app| self.is_recorded(app));
    }

    /// Whether days are kept of `app`: it is installed, and its user keeps a record of it.
    fn is_recorded(&self, app: &ProgramId) -> bool {
        self.packages.installed_program(app).is_some() && self.permissions.keeps_record(app)
    }
}

impl AuditLog for WaOSAuditLog {
    /// Keeps `day` of `program`, an app's id; nothing for a name that is no app recorded.
    fn keep(&self, program: &str, day: &AuditDay) {
        if let Ok(app) = program.parse::<ProgramId>() {
            self.activity.keep(&app, day, |app| self.is_recorded(app));
        }
    }

    fn days(&self, program: &str) -> Vec<AuditDay> {
        let Ok(app) = program.parse::<ProgramId>() else {
            return Vec::new();
        };
        self.activity.days(&app, |app| self.is_recorded(app))
    }
}
