//! The apps a WaOS build carries, built in: part of WaOS while it carries them, as Android reads
//! its system apps from the image it boots. WaOS is handed each one's id and package at start
//! ([`BuiltInApp`]), installs it, and refuses to remove or replace it while it carries it.
//!
//! What the build step that carries them (`cargo xtask built-in-apps`) writes beside each
//! package, and WaOS reads at start, is one format shared by both: a [`Description`] in a file
//! named [`DESCRIPTION`]; on iOS, both are in the app's framework, whose binary carries its code
//! between [`CODE_START`] and [`CODE_END`].

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use waos_package::ProgramId;

/// A built-in app, as WaOS is handed it at start: its id and the package WaOS carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltInApp {
    pub id: ProgramId,
    pub package: PathBuf,
}

/// The file beside each built-in app's package that describes it.
pub const DESCRIPTION: &str = "built-in-app.json";

/// The symbols at the start and the end of a built-in app's code in its framework's binary.
pub const CODE_START: &str = "waos_prebuilt_code";
pub const CODE_END: &str = "waos_prebuilt_code_end";

/// What the build step says of a built-in app beside its package: its package, to install, and
/// the digest and length of its component, which match it to its prebuilt code where it has some.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Description {
    pub id: String,
    pub version: String,
    /// The package's file name, beside the description.
    pub package: String,
    /// The component's SHA-256, as 64 hex digits.
    #[serde(with = "hex")]
    pub component_sha256: [u8; 32],
    pub component_len: u64,
}
