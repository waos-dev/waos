//! What iOS does with a library of apps' code signed on the device (`logic::signed_library`):
//! checks its signature as the system will when it loads it, `F_ADDFILESIGS_RETURN` then
//! `F_CHECK_LV`, as LiveContainer does, so a refused one is known before it is loaded; and loads
//! it with `dlopen`, for the rest of the process, answering where the system mapped its code.
//! The same calls on macOS, for its tests.
//!
//! The invariant: a library opened is never closed, since the engine runs its code in place.

// Asking the kernel to check a signature, and loading a library, is what this module is for.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::fs;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

/// Why the system refuses a library's signature.
#[derive(Debug)]
pub(crate) struct SignatureRefused(pub(crate) String);

impl std::fmt::Display for SignatureRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the system refuses the library's signature: {}", self.0)
    }
}

impl std::error::Error for SignatureRefused {}

const F_ADDFILESIGS_RETURN: c_int = 97;
const F_CHECK_LV: c_int = 98;

/// `fsignatures_t`, which `F_ADDFILESIGS_RETURN` reads and writes.
#[repr(C)]
struct FileSignatures {
    file_start: libc::off_t,
    blob_start: *mut c_void,
    blob_size: libc::size_t,
    fsignatures_size: libc::size_t,
    cdhash: [u8; 20],
    hash_type: c_int,
}

/// `fchecklv_t`, which `F_CHECK_LV` reads and writes.
#[repr(C)]
struct CheckLibraryValidation {
    file_start: libc::off_t,
    error_message_size: libc::size_t,
    error_message: *mut c_void,
}

/// Checks the signature at `signature` in the library at `file` as the system will when it
/// loads it: that the kernel takes it, and that this process may load it, its team being this
/// app's.
pub(crate) fn check(file: &Path, signature: Range<usize>) -> Result<(), SignatureRefused> {
    let path = CString::new(file.as_os_str().as_encoded_bytes())
        .map_err(|error| SignatureRefused(error.to_string()))?;
    // SAFETY: `path` is NUL-terminated.
    let descriptor = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY) };
    if descriptor < 0 {
        return Err(SignatureRefused(
            std::io::Error::last_os_error().to_string(),
        ));
    }
    let checked = check_open(descriptor, signature);
    // SAFETY: the descriptor is the one opened above, closed once.
    unsafe { libc::close(descriptor) };
    checked
}

fn check_open(descriptor: c_int, signature: Range<usize>) -> Result<(), SignatureRefused> {
    let mut signatures = FileSignatures {
        file_start: 0,
        // The signature's offset in the file, as the call takes it.
        blob_start: signature.start as *mut c_void,
        blob_size: signature.len(),
        fsignatures_size: 0,
        cdhash: [0; 20],
        hash_type: 0,
    };
    // SAFETY: an open descriptor and the structure the call takes.
    if unsafe { libc::fcntl(descriptor, F_ADDFILESIGS_RETURN, &mut signatures) } == -1 {
        let error = std::io::Error::last_os_error();
        return Err(SignatureRefused(format!("F_ADDFILESIGS_RETURN: {error}")));
    }
    let mut message = [0u8; 512];
    let mut validation = CheckLibraryValidation {
        file_start: 0,
        error_message_size: message.len(),
        error_message: message.as_mut_ptr().cast(),
    };
    // SAFETY: as above; the message's buffer outlives the call.
    if unsafe { libc::fcntl(descriptor, F_CHECK_LV, &mut validation) } == -1 {
        let error = std::io::Error::last_os_error();
        let said = CStr::from_bytes_until_nul(&message).map_or_else(
            |_| String::new(),
            |said| said.to_string_lossy().into_owned(),
        );
        return Err(SignatureRefused(format!("F_CHECK_LV: {error}: {said}")));
    }
    Ok(())
}

unsafe extern "C" {
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(index: u32) -> *const c_char;
    fn _dyld_get_image_header(index: u32) -> *const c_void;
    fn getsectiondata(
        header: *const c_void,
        segment: *const c_char,
        section: *const c_char,
        size: *mut usize,
    ) -> *const u8;
}

/// Loads the library at `file` for the rest of the process and answers its code,
/// `__TEXT,__waos_code`, where the system mapped it executable.
pub(crate) fn open(file: &Path) -> Result<&'static [u8]> {
    let path = CString::new(file.as_os_str().as_encoded_bytes())?;
    // SAFETY: `path` is NUL-terminated; the library has no initializers.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        // SAFETY: after a failed `dlopen`, `dlerror` answers a NUL-terminated message.
        let said = unsafe { CStr::from_ptr(libc::dlerror()) };
        bail!("dlopen: {}", said.to_string_lossy());
    }
    let opened = fs::canonicalize(file)?;
    // SAFETY: dyld's list of images, read by index below its count.
    let count = unsafe { _dyld_image_count() };
    for index in 0..count {
        // SAFETY: an index below the count; dyld answers a NUL-terminated path.
        let name = unsafe { CStr::from_ptr(_dyld_get_image_name(index)) };
        let name = Path::new(OsStr::from_bytes(name.to_bytes()));
        if fs::canonicalize(name).ok().as_deref() != Some(opened.as_path()) {
            continue;
        }
        let mut size = 0;
        // SAFETY: the image's header, and NUL-terminated names.
        let start = unsafe {
            getsectiondata(
                _dyld_get_image_header(index),
                c"__TEXT".as_ptr(),
                c"__waos_code".as_ptr(),
                &mut size,
            )
        };
        ensure!(!start.is_null(), "the library holds no code");
        // SAFETY: the section, mapped for as long as the library is loaded, which is for good.
        return Ok(unsafe { std::slice::from_raw_parts(start, size) });
    }
    Err(anyhow::anyhow!("dyld does not list the library it loaded"))
        .context(file.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::signed_library::{
        HEADER_SIZE, SigningIdentity, code_in, signature_in, signed_library,
    };

    /// A throwaway self-signed identity, as `logic::signed_library`'s tests make theirs.
    fn test_identity() -> SigningIdentity {
        let p12 = include_bytes!("../logic/signed_library/test-certificates/modern.p12");
        SigningIdentity::from_p12(p12, "123123").unwrap()
    }

    #[test]
    fn a_library_signed_here_is_checked_and_loaded_and_holds_its_code() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("app.signed");
        let code: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let library = signed_library(&code, &test_identity(), "dev.waos.app").unwrap();
        fs::write(&file, &library).unwrap();

        check(&file, signature_in(&library[..HEADER_SIZE]).unwrap()).unwrap();
        let opened = open(&file).unwrap();

        assert_eq!(opened, &code[..]);
        assert_eq!(code_in(&library), Some(&code[..]));
    }

    #[test]
    fn codesign_reads_the_signature_s_identifier_pages_requirement_and_cms() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("app.signed");
        let library = signed_library(&[1; 5000], &test_identity(), "dev.waos.app").unwrap();
        fs::write(&file, &library).unwrap();

        let shown = std::process::Command::new("codesign")
            .args(["--display", "--verbose=4"])
            .arg(&file)
            .output()
            .unwrap();

        let said = String::from_utf8_lossy(&shown.stderr);
        for line in [
            "Identifier=dev.waos.app",
            "Format=Mach-O thin (arm64)",
            "Hash type=sha256 size=32",
            "CMSDigestType=2",
            "Internal requirements count=1",
        ] {
            assert!(said.contains(line), "{line} in {said}");
        }
    }
}
