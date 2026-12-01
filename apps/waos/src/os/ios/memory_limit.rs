//! The memory iOS lets this app use, which it ends the app beyond.

// Asking the system for the limit is what this module is for.
#![allow(unsafe_code)]

unsafe extern "C" {
    /// The bytes the app may still allocate before iOS ends it (`os/proc.h`, iOS 13).
    fn os_proc_available_memory() -> usize;
}

/// The bytes this app may still allocate before iOS ends it.
pub(crate) fn available_memory() -> usize {
    // SAFETY: the call takes nothing and reads the process's own limit.
    unsafe { os_proc_available_memory() }
}
