//! What each app did ([`WaOSActivity`]), as its settings page and the library's apps used most
//! lately read it.

use std::sync::Arc;

use waos_engine::AuditDay;
use waos_package::ProgramId;

use crate::Services;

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
