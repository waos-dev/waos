//! What a WaOS build says of each app it carries, built in: written by the build step that
//! prebuilds their code (`cargo xtask built-in-apps`) and read by WaOS at start, so the two share
//! one format. Each app's [`BuiltInApp`] is a file named [`DESCRIPTION`] beside its package; on
//! iOS both are in the app's framework, whose binary carries its code between [`CODE_START`] and
//! [`CODE_END`].

use serde::{Deserialize, Serialize};

/// The file beside each built-in app's package that describes it.
pub const DESCRIPTION: &str = "built-in-app.json";

/// The symbols at the start and the end of a built-in app's code in its framework's binary.
pub const CODE_START: &str = "waos_prebuilt_code";
pub const CODE_END: &str = "waos_prebuilt_code_end";

/// One built-in app, as WaOS needs it at start: its package, to install, and the digest and
/// length of its component, which match it to its prebuilt code.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct BuiltInApp {
    pub id: String,
    pub version: String,
    /// The package's file name, beside the description.
    pub package: String,
    /// The component's SHA-256, as 64 hex digits.
    #[serde(with = "hex")]
    pub component_sha256: [u8; 32],
    pub component_len: u64,
}
