//! Prebuilt code: apps' code compiled when the platform was built, which it hands the engine at
//! start, as Android's preopt compiles its system apps into the system image and Flutter's
//! `App.framework` carries a precompiled app on iOS. For a component of the exact content it was
//! compiled from (its SHA-256), it is current code, loaded in place of a code folder's.
//!
//! Prebuilt code is in one of two places, by whether the process can make code executable:
//! - **a code folder shipped with the platform** ([`PrebuiltCodePlace::Folder`]), compiled by the
//!   build step's [`Compiler::compile`](crate::Compiler::compile) and named as every code folder's
//!   files are, so an engine of other settings finds none of its own there;
//! - **a signed binary the system loaded** ([`PrebuiltCodePlace::InBinary`]), whose code the
//!   system already maps executable, run in place: where the process cannot make code executable
//!   itself, as iOS without a debugger, the one way to native code.
//!
//! The invariants: a component is matched to prebuilt code by its content, never its name or its
//! app; a component's digest is taken once, and only where its length is a prebuilt app's, since
//! an installed component never changes; and the code memory of an engine that runs code in a
//! binary leaves that code alone, and asks the platform's (or refuses) for any other.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use sha2::{Digest, Sha256};
use wasmtime::{CustomCodeMemory, bail};

use crate::code_execution::CodeExecution;

/// The apps' code the platform carries, compiled with `execution`'s settings: the value its build
/// step compiled them with ([`native_code_execution`](crate::native_code_execution)).
#[derive(Clone, Debug)]
pub struct PrebuiltCode {
    pub execution: CodeExecution,
    pub apps: Vec<PrebuiltApp>,
}

impl PrebuiltCode {
    /// None: every app's code is compiled on the device.
    pub fn none() -> PrebuiltCode {
        PrebuiltCode {
            execution: CodeExecution::default(),
            apps: Vec::new(),
        }
    }
}

/// One app's prebuilt code, for the component of exactly this content.
#[derive(Clone, Debug)]
pub struct PrebuiltApp {
    /// The component's SHA-256, as its package records it.
    pub component_sha256: [u8; 32],
    /// The component's length in bytes, which spares a digest of every other component.
    pub component_len: u64,
    pub code: PrebuiltCodePlace,
}

/// Where prebuilt code is.
#[derive(Clone, Debug)]
pub enum PrebuiltCodePlace {
    /// A code folder the platform ships, compiled at its build.
    Folder(PathBuf),
    /// A signed binary's section the system loaded, executable already, aligned to 16 KiB.
    InBinary(&'static [u8]),
}

/// The prebuilt apps, by their component's digest, and the digests of the components looked up.
pub(crate) struct PrebuiltIndex {
    apps: HashMap<[u8; 32], PrebuiltCodePlace>,
    lengths: Vec<u64>,
    digests: Mutex<HashMap<PathBuf, Option<[u8; 32]>>>,
}

impl PrebuiltIndex {
    pub(crate) fn new(prebuilt: &PrebuiltCode) -> PrebuiltIndex {
        PrebuiltIndex {
            apps: (prebuilt.apps.iter())
                .map(|app| (app.component_sha256, app.code.clone()))
                .collect(),
            lengths: prebuilt.apps.iter().map(|app| app.component_len).collect(),
            digests: Mutex::default(),
        }
    }

    /// The prebuilt code of the component at `component`, where there is some for its content.
    pub(crate) fn code_of(&self, component: &Path) -> Option<&PrebuiltCodePlace> {
        let digest = self.digest_of(component)?;
        self.apps.get(&digest)
    }

    /// The SHA-256 of the component at `component`, taken once; none where its length is no
    /// prebuilt app's, or it cannot be read.
    fn digest_of(&self, component: &Path) -> Option<[u8; 32]> {
        if self.lengths.is_empty() {
            return None;
        }
        let mut digests = self.digests.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(digest) = digests.get(component) {
            return *digest;
        }
        let digest = (std::fs::metadata(component).ok())
            .filter(|metadata| self.lengths.contains(&metadata.len()))
            .and_then(|_| sha256_of(component).ok());
        digests.insert(component.to_owned(), digest);
        digest
    }
}

fn sha256_of(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; 1 << 20];
    loop {
        let read = io::Read::read(&mut file, &mut chunk)?;
        if read == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&chunk[..read]);
    }
}

/// The address ranges of the prebuilt code in binaries, executable already.
pub(crate) fn ranges_in_binaries(prebuilt: &PrebuiltCode) -> Vec<Range<usize>> {
    (prebuilt.apps.iter())
        .filter_map(|app| match app.code {
            PrebuiltCodePlace::InBinary(code) => Some(code.as_ptr_range()),
            PrebuiltCodePlace::Folder(_) => None,
        })
        .map(|range| range.start as usize..range.end as usize)
        .collect()
}

/// The size of a page of code in a binary: arm64's 16 KiB, to which prebuilt code is aligned.
const BINARY_PAGE: usize = 16 << 10;

/// The code memory of an engine that runs prebuilt code in binaries: code within them is
/// executable already, as the system loaded it, and is left alone; other code is made executable
/// by `other`, the platform's code memory, or refused where there is none.
pub(crate) struct CodeMemoryBesideBinaries {
    pub(crate) binaries: Vec<Range<usize>>,
    pub(crate) other: Option<Arc<dyn CustomCodeMemory>>,
}

impl CodeMemoryBesideBinaries {
    fn in_a_binary(&self, code: *const u8, len: usize) -> bool {
        let start = code as usize;
        (self.binaries.iter()).any(|binary| binary.start <= start && start + len <= binary.end)
    }
}

impl CustomCodeMemory for CodeMemoryBesideBinaries {
    fn required_alignment(&self) -> usize {
        (self.other.as_ref())
            .map_or(BINARY_PAGE, |other| other.required_alignment())
            .max(BINARY_PAGE)
    }

    fn publish_executable(&self, code: *const u8, len: usize) -> wasmtime::Result<()> {
        if self.in_a_binary(code, len) {
            return Ok(());
        }
        match &self.other {
            Some(other) => other.publish_executable(code, len),
            None => bail!("only code in a signed binary runs here, and this code is not"),
        }
    }

    fn unpublish_executable(&self, code: *const u8, len: usize) -> wasmtime::Result<()> {
        if self.in_a_binary(code, len) {
            return Ok(());
        }
        match &self.other {
            Some(other) => other.unpublish_executable(code, len),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static BINARY: [u8; 64] = [0; 64];

    fn beside_binary(other: Option<Arc<dyn CustomCodeMemory>>) -> CodeMemoryBesideBinaries {
        let binary = BINARY.as_ptr_range();
        let binary = binary.start as usize..binary.end as usize;
        CodeMemoryBesideBinaries {
            binaries: std::iter::once(binary).collect(),
            other,
        }
    }

    #[test]
    fn code_in_a_binary_is_left_as_the_system_loaded_it() {
        let memory = beside_binary(None);
        memory
            .publish_executable(BINARY[16..].as_ptr(), 32)
            .unwrap();
        memory
            .unpublish_executable(BINARY[16..].as_ptr(), 32)
            .unwrap();
    }

    #[test]
    fn other_code_is_refused_where_binaries_are_all_that_may_run() {
        let memory = beside_binary(None);
        let elsewhere = [0u8; 16];
        assert!(memory.publish_executable(elsewhere.as_ptr(), 16).is_err());
    }
}
