//! JIT on iOS: native code made executable with the help of an attached debugger, the way iOS's
//! emulators do it from iOS 26 (DukeX's `tcg/ios-jit.c`, ARMSX2's `common/Darwin/DarwinMisc.cpp`).
//! A page that was writable never becomes executable there, so a program's code is moved onto
//! fresh read-execute pages, which the debugger prepares, and written through a second, writable
//! mapping of the same pages. The debugger is StikDebug running its `universal.js` script, which
//! stays attached and answers a `brk #0xf00d` with `x16` = 1 by preparing the pages `x0` and `x1`
//! name.
//!
//! The invariant: only this module asks the debugger, one request at a time, and only while one
//! is attached: with none, the `brk` would end the process, so code published once the debugger
//! has detached, before or while it prepares the pages, is refused (`DebuggerDetached`), and the
//! apps already running are untouched.

// Asking the kernel and the debugger for executable memory is what this module is for.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};
use std::{ptr, slice};

use mach2::kern_return::KERN_SUCCESS;
use mach2::traps::mach_task_self;
use mach2::vm::{mach_vm_deallocate, mach_vm_remap};
use mach2::vm_inherit::VM_INHERIT_NONE;
use mach2::vm_statistics::VM_FLAGS_ANYWHERE;
use wasmtime::{CustomCodeMemory, Result, bail, ensure};

use crate::os::code_execution::debugger_still_attached;

/// What `universal.js` reads in `x16` as a request to prepare a region (`CMD_PREPARE_REGION`).
const PREPARE_REGION: usize = 1;

/// `kp_proc.p_flag`'s bit for a process a debugger traces (`P_TRACED`, `sys/proc.h`).
const P_TRACED: i32 = 0x800;

/// `struct kinfo_proc` (`sys/sysctl.h`), whose one field read is `kp_proc.p_flag`, after the two
/// pointers of `p_un` and those of `p_vmspace` and `p_sigacts`.
#[repr(C)]
struct ProcessInfo {
    before_flags: [usize; 4],
    flags: i32,
    after_flags: [u8; 612],
}

const _: () = assert!(
    size_of::<ProcessInfo>() == 648,
    "the size of `struct kinfo_proc`"
);

/// Whether a debugger is attached to this process now, as Apple's Technical Q&A QA1361 asks it.
/// False when the kernel does not say.
pub(crate) fn is_debugger_attached() -> bool {
    let pid = i32::try_from(std::process::id()).expect("a pid fits a `pid_t`");
    let mut name = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    let mut info = ProcessInfo {
        before_flags: [0; 4],
        flags: 0,
        after_flags: [0; 612],
    };
    let mut size = size_of::<ProcessInfo>();
    // SAFETY: `info` is a `struct kinfo_proc` of `size` bytes, which the call fills.
    let status = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            4,
            (&raw mut info).cast(),
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    status == 0 && info.flags & P_TRACED != 0
}

/// wasmtime's code memory, made executable through the attached debugger.
pub(crate) struct DebuggerCodeMemory;

impl CustomCodeMemory for DebuggerCodeMemory {
    fn required_alignment(&self) -> usize {
        page_size()
    }

    fn publish_executable(&self, code: *const u8, len: usize) -> Result<()> {
        debugger_still_attached(is_debugger_attached()).map_err(wasmtime::Error::new)?;
        // SAFETY: wasmtime hands over `len` bytes at `code`, readable and page aligned, that
        // nothing runs or writes while it publishes them.
        let contents = unsafe { slice::from_raw_parts(code, len) }.to_vec();
        // SAFETY: as above; the pages are replaced by fresh ones that are given the same bytes.
        unsafe { map_fresh_pages(code, len, libc::PROT_READ | libc::PROT_EXEC)? };
        ask_debugger_to_prepare(code, len)?;
        // SAFETY: the pages at `code` are this region's, mapped above, and hold `len` bytes.
        unsafe { write_through_alias(code, &contents) }
    }

    fn unpublish_executable(&self, code: *const u8, len: usize) -> Result<()> {
        // SAFETY: wasmtime hands over `len` bytes at `code`, readable and page aligned, from which
        // no code runs any more.
        let contents = unsafe { slice::from_raw_parts(code, len) }.to_vec();
        // SAFETY: as above; the pages are replaced by fresh writable ones given the same bytes.
        unsafe {
            map_fresh_pages(code, len, libc::PROT_READ | libc::PROT_WRITE)?;
            ptr::copy_nonoverlapping(contents.as_ptr(), code.cast_mut(), len);
        }
        Ok(())
    }
}

/// The size of a page of memory.
fn page_size() -> usize {
    // SAFETY: `sysconf` reads a value of the system's.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(size).expect("a page size")
}

/// Replaces the pages at `start` with fresh anonymous ones of protection `protection`.
///
/// # Safety
/// The `len` bytes at `start` are the caller's to replace, page aligned.
unsafe fn map_fresh_pages(start: *const u8, len: usize, protection: i32) -> Result<()> {
    // SAFETY: the caller owns the region, which `MAP_FIXED` replaces in place.
    let mapped = unsafe {
        libc::mmap(
            start.cast_mut().cast(),
            len,
            protection,
            libc::MAP_FIXED | libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if mapped != start.cast_mut().cast::<c_void>() {
        bail!(
            "mapping fresh pages for code: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

/// Asks the attached debugger to prepare the read-execute pages at `start` for code.
fn ask_debugger_to_prepare(start: *const u8, len: usize) -> Result<()> {
    static ONE_REQUEST_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_REQUEST_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let prepared: usize;
    // SAFETY: the debugger stops at the `brk`, writes the region's pages and `x0`, and resumes
    // after it; this module's caller made sure one is attached.
    unsafe {
        std::arch::asm!(
            "brk #0xf00d",
            inout("x0") start as usize => prepared,
            in("x1") len,
            in("x16") PREPARE_REGION,
            options(nostack),
        );
    }
    // `universal.js` moves past the `brk` before it prepares, and `x0` holds `start` already, so a
    // debugger that ended partway, as StikDebug killed for its CPU does, detaches and resumes this
    // thread as if the pages were prepared: only one still attached has finished.
    debugger_still_attached(is_debugger_attached()).map_err(wasmtime::Error::new)?;
    ensure!(
        prepared == start as usize,
        "the debugger did not prepare the code's pages: is StikDebug's universal.js assigned to WaOS?"
    );
    Ok(())
}

/// Writes `contents` into the read-execute pages at `code` through a writable mapping of them.
///
/// # Safety
/// The pages at `code` are the caller's and hold `contents.len()` bytes, page aligned.
unsafe fn write_through_alias(code: *const u8, contents: &[u8]) -> Result<()> {
    let len = contents.len();
    let mut alias = 0;
    let (mut current, mut maximum) = (0, 0);
    // SAFETY: maps the pages at `code`, which the caller owns, a second time, anywhere.
    let remapped = unsafe {
        mach_vm_remap(
            mach_task_self(),
            &mut alias,
            len as u64,
            0,
            VM_FLAGS_ANYWHERE,
            mach_task_self(),
            code as u64,
            0,
            &mut current,
            &mut maximum,
            VM_INHERIT_NONE,
        )
    };
    ensure!(
        remapped == KERN_SUCCESS,
        "mapping the code's pages writable: kern_return {remapped}"
    );
    let alias_start = alias as *mut u8;
    // SAFETY: the alias is the `len` bytes just mapped, the same pages as `code`'s.
    let written = unsafe {
        if libc::mprotect(alias_start.cast(), len, libc::PROT_READ | libc::PROT_WRITE) == 0 {
            ptr::copy_nonoverlapping(contents.as_ptr(), alias_start, len);
            sys_dcache_flush(alias_start.cast(), len);
            sys_icache_invalidate(code.cast_mut().cast(), len);
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    };
    // SAFETY: the alias is this function's own mapping, which nothing else holds.
    unsafe { mach_vm_deallocate(mach_task_self(), alias, len as u64) };
    if let Err(error) = written {
        bail!("making the code's alias writable: {error}");
    }
    Ok(())
}

unsafe extern "C" {
    /// Writes the data cache's lines for `len` bytes at `start` to memory
    /// (`libkern/OSCacheControl.h`).
    fn sys_dcache_flush(start: *mut c_void, len: usize);
    /// Drops the instruction cache's lines for `len` bytes at `start`, so new code there runs.
    fn sys_icache_invalidate(start: *mut c_void, len: usize);
}
