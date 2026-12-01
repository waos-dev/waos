//! How this system's apps' code runs, decided once as WaOS starts and handed to the engine
//! (`waos_engine::CodeExecution`): native code, in the settings native code takes on WaOS's target
//! (`waos_engine::native_code_execution`), made executable the system's own way, on every system
//! but iOS. iOS gives an app no executable memory, so there apps are interpreted, but on an
//! iPhone or iPad with a debugger attached as WaOS starts: StikDebug running its `universal.js`,
//! which prepares memory for native code (`ios::jit`). The simulator is interpreted too, held to
//! an iPhone's rule without a debugger, so it fails where one would.

use std::fmt;

use waos_engine::CodeExecution;

/// The target triple WaOS is built for.
#[cfg(not(all(target_os = "ios", target_abi = "sim")))]
const TARGET: &str = env!("WAOS_TARGET");

/// The settings native code takes on WaOS's own target; the simulator runs none.
#[cfg(not(all(target_os = "ios", target_abi = "sim")))]
pub(super) fn native_code_here() -> CodeExecution {
    waos_engine::native_code_execution(TARGET).expect("WaOS's own target is a target triple")
}

/// An iPhone or iPad: native code from memory the debugger prepares while one is attached,
/// interpreted otherwise.
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) fn code_execution() -> CodeExecution {
    use std::sync::Arc;

    use super::ios;

    tracing::info!(
        "iOS lets WaOS allocate {:.1} GB more",
        ios::available_memory() as f64 / f64::from(1 << 30)
    );
    if !ios::is_debugger_attached() {
        return CodeExecution::Interpreted;
    }
    native_code_here().with_code_memory(Arc::new(ios::DebuggerCodeMemory))
}

/// iOS's simulator: interpreted, as an iPhone without a debugger.
#[cfg(all(target_os = "ios", target_abi = "sim"))]
pub(crate) fn code_execution() -> CodeExecution {
    CodeExecution::Interpreted
}

/// A desktop's or Android's: native code the system makes executable.
#[cfg(not(target_os = "ios"))]
pub(crate) fn code_execution() -> CodeExecution {
    native_code_here()
}

/// Why native code could not be made executable: the debugger that prepares its memory has
/// detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DebuggerDetached;

impl fmt::Display for DebuggerDetached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("native code needs the debugger to prepare memory, and it has detached")
    }
}

impl std::error::Error for DebuggerDetached {}

/// Whether code may still be made executable by asking the debugger, which only one `attached`
/// can answer: with none, asking would end WaOS.
#[cfg_attr(
    not(any(all(target_os = "ios", not(target_abi = "sim")), test)),
    expect(
        dead_code,
        reason = "an iPhone's and an iPad's alone, and their tests'"
    )
)]
pub(crate) fn debugger_still_attached(attached: bool) -> Result<(), DebuggerDetached> {
    if attached {
        Ok(())
    } else {
        Err(DebuggerDetached)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_made_executable_while_the_debugger_is_attached() {
        assert_eq!(debugger_still_attached(true), Ok(()));
    }

    #[test]
    fn code_is_refused_once_the_debugger_has_detached() {
        let refused = debugger_still_attached(false).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "native code needs the debugger to prepare memory, and it has detached"
        );
    }
}
