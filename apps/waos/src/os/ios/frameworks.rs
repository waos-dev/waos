//! The built-in apps' frameworks, in the app's `Frameworks` folder: one per app, made by the
//! build step that prebuilds their code (`cargo xtask built-in-apps`), with the app's package and
//! description beside a binary whose `__TEXT` carries its code. The system maps that code
//! executable as it loads the binary, which is the one way to native code on iOS without a
//! debugger.
//!
//! The invariant: a framework opened is never closed, so the code it carries lives as long as the
//! process, as the engine runs it in place.

// Opening a framework and reading its symbols is what this module is for.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use waos::built_in_apps::{BuiltInApp, CODE_END, CODE_START, DESCRIPTION, Description};
use waos_engine::{CodeExecution, PrebuiltApp, PrebuiltCodePlace};

use crate::os::built_in_apps::CarriedApps;

/// The apps carried in the app's `Frameworks` folder, their code compiled with `execution`'s
/// settings; a framework that cannot be read is said, and the rest are carried.
pub(crate) fn carried_apps(execution: CodeExecution) -> CarriedApps {
    let mut carried = CarriedApps::none();
    carried.prebuilt.execution = execution;
    let frameworks = match frameworks_folder() {
        Ok(folder) => folder,
        Err(error) => {
            tracing::warn!("WaOS's frameworks cannot be read: {error:#}");
            return carried;
        }
    };
    let Ok(entries) = fs::read_dir(&frameworks) else {
        return carried;
    };
    for framework in entries.filter_map(|entry| Some(entry.ok()?.path())) {
        if !framework.join(DESCRIPTION).is_file() {
            continue;
        }
        match carried_app(&framework) {
            Ok((app, prebuilt)) => {
                tracing::info!(
                    "built-in app carried in {}, its code in its binary",
                    framework.display()
                );
                carried.apps.push(app);
                carried.prebuilt.apps.push(prebuilt);
            }
            Err(error) => tracing::warn!(
                "the built-in app in {} is not carried: {error:#}",
                framework.display()
            ),
        }
    }
    carried
}

/// The app's `Frameworks` folder, beside its executable.
fn frameworks_folder() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let bundle = executable
        .parent()
        .context("the executable is in its bundle")?;
    Ok(bundle.join("Frameworks"))
}

/// The app in `framework`, with its package, and its prebuilt code.
fn carried_app(framework: &Path) -> Result<(BuiltInApp, PrebuiltApp)> {
    let description: Description = serde_json::from_slice(&fs::read(framework.join(DESCRIPTION))?)?;
    let code = code_in(&framework.join(&description.id))?;
    let prebuilt = PrebuiltApp {
        component_sha256: description.component_sha256,
        component_len: description.component_len,
        code: PrebuiltCodePlace::InBinary(code),
    };
    let app = BuiltInApp {
        id: description.id.parse()?,
        package: framework.join(&description.package),
    };
    Ok((app, prebuilt))
}

/// The code the framework binary at `binary` carries, between its [`CODE_START`] and
/// [`CODE_END`], the binary opened for good.
fn code_in(binary: &Path) -> Result<&'static [u8]> {
    let path = CString::new(binary.as_os_str().as_encoded_bytes())?;
    // SAFETY: `path` is a NUL-terminated path; the binary is a framework the app carries, signed
    // with it, whose initializers are none of its own.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    ensure!(!handle.is_null(), "dlopen: {}", last_error());
    let start = symbol(handle, CODE_START)?;
    let end = symbol(handle, CODE_END)?;
    ensure!(end >= start, "its code ends before it starts");
    // SAFETY: the bytes between the two symbols are the binary's `__TEXT,__waos_code`, mapped
    // read-only and executable for as long as the handle is open, which is for good.
    Ok(unsafe { std::slice::from_raw_parts(start, end as usize - start as usize) })
}

/// The address of `name` in the binary `handle` opened.
fn symbol(handle: *mut libc::c_void, name: &str) -> Result<*const u8> {
    let name = CString::new(name)?;
    // SAFETY: `handle` is an open binary's and `name` a NUL-terminated symbol name.
    let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
    ensure!(!address.is_null(), "dlsym: {}", last_error());
    Ok(address.cast())
}

/// What `dlerror` says of the last failure.
fn last_error() -> String {
    // SAFETY: `dlerror` answers a NUL-terminated string the system keeps, or null.
    let said = unsafe { libc::dlerror() };
    if said.is_null() {
        return "no reason given".to_owned();
    }
    // SAFETY: as above, not null.
    unsafe { CStr::from_ptr(said) }
        .to_string_lossy()
        .into_owned()
}
