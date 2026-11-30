//! The process's code-signing status, as the kernel keeps it: whether a debugger is attached,
//! which on iOS is what lets an app map code it did not sign.

// Asking the kernel for the status is what this module is for.
#![allow(unsafe_code)]

use std::ffi::c_void;

/// `csops`' operation that reads the status flags (`CS_OPS_STATUS`, xnu's `sys/codesign.h`).
const CS_OPS_STATUS: u32 = 0;

/// The status flag set while a debugger is attached, or has been (`CS_DEBUGGED`).
const CS_DEBUGGED: u32 = 0x1000_0000;

unsafe extern "C" {
    /// xnu's code-signing operations on a process (`sys/codesign.h`), in libSystem.
    fn csops(pid: i32, ops: u32, useraddr: *mut c_void, usersize: usize) -> i32;
}

/// Whether a debugger is attached to this process, or has been since it started: the kernel then
/// lets it map pages executable that no signature covers. False when the kernel does not say.
pub(crate) fn is_debugged() -> bool {
    let mut flags: u32 = 0;
    let pid = i32::try_from(std::process::id()).expect("a pid fits a `pid_t`");
    // SAFETY: `flags` is a `u32` the call writes the status into, and its size is the one given.
    let status = unsafe {
        csops(
            pid,
            CS_OPS_STATUS,
            (&raw mut flags).cast(),
            size_of::<u32>(),
        )
    };
    status == 0 && flags & CS_DEBUGGED != 0
}
