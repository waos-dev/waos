//! The app a program's windows are in brought forward with its window, where the system activates
//! an application apart from its windows: on macOS, through Waft's `MacOs::activate_application`,
//! macOS's cooperative activation, honoured where the app in front yielded its activation to this
//! one, as WaOS yields it as it asks for what the user must see. Elsewhere an app comes forward
//! with its window activated, and there is nothing more to do.

use waft::App;

/// Asks the system to bring this process's app forward, its key window with the focus, where the
/// system activates an application apart from its windows.
#[cfg(target_os = "macos")]
pub fn activate_application(app: &App) {
    let platform = app.platform();
    let macos = platform
        .downcast_ref::<waft_embedder_winit::WinitPlatform>()
        .and_then(waft_embedder_winit::WinitPlatform::macos);
    if let Some(macos) = macos {
        macos.activate_application();
    }
}

/// Nothing: the app comes forward with its window activated.
#[cfg(not(target_os = "macos"))]
pub fn activate_application(_app: &App) {}
