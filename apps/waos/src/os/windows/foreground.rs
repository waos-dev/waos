//! The right to bring a window to the front, which Windows gives only to the process the user is
//! working with, handed to another process (`AllowSetForegroundWindow`).

// The right is handed through a system call: that is the `unsafe` here.
#![allow(unsafe_code)]

use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

/// Lets the process `process` bring a window to the front, as this process may; nothing where
/// this process may not itself.
pub(crate) fn allow_set_foreground_window(process: u32) {
    // SAFETY: takes a process id and no pointers.
    unsafe { AllowSetForegroundWindow(process) };
}
