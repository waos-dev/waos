//! WaOS's shell on iOS: on an iPad each app's window is a window scene of its own beside WaOS's, as
//! on Android each is a task of its own, unless the user shows apps inside WaOS's deck, so where
//! apps open is the user's choice; an iPhone allows WaOS one screen, so each app opens in a tab of
//! the deck. An app's file dialogs open over a screen and its notifications are posted under
//! WaOS's name; nothing lists the installed apps outside WaOS, so the user opens one only in
//! WaOS's library.
//!
//! The invariant an editor could break: the engine's shell here is the parts every system takes
//! from Waft, unchanged; what iOS does differently is said here, and nowhere else.

use std::sync::Arc;

use waft::App;
use waos_engine::{DeviceCameras, DeviceImageCodecs};

use crate::logic::folders::AppFolders;
use crate::logic::program_identities::Identities;
use crate::state::shells::{SharedParts, SystemShell};

/// Whether WaOS's simulated camera is there: not built on iOS.
pub(crate) const SIMULATED_CAMERA: bool = false;

/// Whether each app may have a place of its own beside WaOS's, so where apps open is the user's
/// choice: on an iPad, where WaOS has more than one window, as Waft's host tells by putting WaOS's
/// own view in a window WaOS manages; not on an iPhone, which allows WaOS one screen.
pub(crate) fn apps_open_as_chosen(app: &App) -> bool {
    app.platform()
        .views()
        .iter()
        .any(|view| view.window().is_some())
}

/// WaOS's shell on iOS: `shared`'s, in WaOS's one window.
pub(crate) fn shell(_app: &mut App, shared: SharedParts<'_>) -> SystemShell {
    SystemShell::in_one_window(shared.shell)
}

/// None: an app's windows are WaOS's own, tabs of its deck or its window scenes.
pub(crate) fn app_identities(_folders: &AppFolders) -> Option<Identities> {
    None
}

/// None: the simulated camera is not built on iOS.
pub(crate) fn simulated_cameras(
    _codecs: Option<Arc<dyn DeviceImageCodecs>>,
) -> Option<Box<dyn DeviceCameras>> {
    None
}
