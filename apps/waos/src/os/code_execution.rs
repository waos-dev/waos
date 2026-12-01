//! How this system's apps' code runs, decided once as WaOS starts and handed to the engine
//! (`waos_engine::CodeExecution`): native code the system makes executable, on every system but
//! iOS, which gives an app no executable memory, so there apps are interpreted. The simulator is
//! interpreted too, held to an iPhone's rule, so it fails where one would.

use waos_engine::CodeExecution;

/// An iPhone or iPad: interpreted. WaOS logs the memory iOS lets it allocate, which its increased
/// memory limit raises.
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) fn code_execution() -> CodeExecution {
    tracing::info!(
        "iOS lets WaOS allocate {:.1} GB more",
        super::ios::available_memory() as f64 / f64::from(1 << 30)
    );
    CodeExecution::Interpreted
}

/// iOS's simulator: interpreted, as an iPhone.
#[cfg(all(target_os = "ios", target_abi = "sim"))]
pub(crate) fn code_execution() -> CodeExecution {
    CodeExecution::Interpreted
}

/// A desktop's or Android's: native code the system makes executable, in a large address space.
#[cfg(not(target_os = "ios"))]
pub(crate) fn code_execution() -> CodeExecution {
    CodeExecution::default()
}
