//! The apps this WaOS carries, built in, as the platform hands them to WaOS at start: their
//! packages, which WaOS installs (`waos::Config::built_in_apps`), and their prebuilt code, which
//! the engine runs in place of compiling it (`waos_engine::PrebuiltCode`). On an iPhone or iPad,
//! one framework each in the app's `Frameworks` (`ios::frameworks`); elsewhere none yet.

use waos::built_in_apps::BuiltInApp;
use waos_engine::PrebuiltCode;

/// The built-in apps, with their packages, and their prebuilt code.
pub(crate) struct CarriedApps {
    pub(crate) apps: Vec<BuiltInApp>,
    pub(crate) prebuilt: PrebuiltCode,
}

impl CarriedApps {
    /// None.
    pub(crate) fn none() -> CarriedApps {
        CarriedApps {
            apps: Vec::new(),
            prebuilt: PrebuiltCode::none(),
        }
    }
}

/// An iPhone or iPad: the apps in its frameworks, their code compiled as native code takes it on
/// WaOS's target.
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) fn carried_apps() -> CarriedApps {
    super::ios::carried_apps(super::code_execution::native_code_here())
}

/// Elsewhere: none yet.
#[cfg(not(all(target_os = "ios", not(target_abi = "sim"))))]
pub(crate) fn carried_apps() -> CarriedApps {
    CarriedApps::none()
}
