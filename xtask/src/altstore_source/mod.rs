//! WaOS's AltStore source, `altstore.json`, for one release: WaOS at that version, read from its
//! `.ipa`, as AltStore Classic and SideStore install it
//! (<https://faq.altstore.io/developers/make-a-source>). `cargo xtask altstore-source` writes it as
//! a release is made (`release-app.yml`), and the mirror (`mirror-release.yml`) publishes the
//! latest release's at <https://download.waos.app/altstore.json>; each release's `.ipa` and icon
//! stay under its tag, where the source points.
//!
//! The invariants a later editor will break:
//! - `appPermissions` lists every entitlement the app's signature asks for and every usage
//!   description its Info.plist has: AltStore refuses to install an app whose source leaves one
//!   out (`VerifyAppOperation.swift` in altstoreio/AltStore).
//! - The source lists the latest version alone: AltStore compares the first version listed with
//!   the one installed, and needs no history (<https://faq.altstore.io/developers/updating-apps>).

mod ipa;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Serialize;

pub use ipa::{Ipa, read_ipa};

/// Where each release's files are served (`mirror-release.yml`): `<tag>/<file>`.
const DOWNLOADS: &str = "https://download.waos.app/";

const DESCRIPTION: &str = "Apps on demand. Secure. Fast. Efficient.\n\n\
    WaOS runs apps that draw with the GPU and need nothing of a browser. Each app runs in its own \
    sandbox with only what you allow it (files, network, camera, microphone), and one build runs \
    on every platform WaOS runs on.";

/// One release of WaOS: its tag, when it was released, in ISO 8601, and its `.ipa`.
pub struct Release<'a> {
    pub tag: &'a str,
    pub date: &'a str,
    pub ipa: &'a Ipa,
}

/// An AltStore source, in the fields AltStore reads.
#[derive(Debug, Serialize)]
pub struct Source {
    pub name: String,
    /// Read by AltStore before 2.0; later versions and SideStore name a source by its URL.
    pub identifier: String,
    pub website: String,
    #[serde(rename = "iconURL")]
    pub icon_url: String,
    pub apps: Vec<StoreApp>,
}

/// An app a source offers.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreApp {
    pub name: String,
    pub bundle_identifier: String,
    pub developer_name: String,
    pub localized_description: String,
    #[serde(rename = "iconURL")]
    pub icon_url: String,
    pub category: String,
    pub app_permissions: AppPermissions,
    pub versions: Vec<AppVersion>,
}

/// What AltStore checks an app against before it installs it.
#[derive(Debug, Serialize)]
pub struct AppPermissions {
    pub entitlements: BTreeSet<String>,
    /// Each usage description, by its Info.plist key, with the sentence the system shows.
    pub privacy: BTreeMap<String, String>,
}

/// One version of an app.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppVersion {
    pub version: String,
    pub build_version: String,
    pub date: String,
    #[serde(rename = "downloadURL")]
    pub download_url: String,
    pub size: u64,
    #[serde(rename = "minOSVersion")]
    pub min_os_version: String,
}

/// Writes the source of the release whose `.ipa` is at `ipa`, tagged `tag` and released on `date`,
/// to `out`.
pub fn write(ipa: &Path, tag: &str, date: &str, out: &Path) -> Result<()> {
    let ipa = read_ipa(ipa).with_context(|| format!("reading {}", ipa.display()))?;
    let source = source(&Release {
        tag,
        date,
        ipa: &ipa,
    })?;
    let json = serde_json::to_string_pretty(&source)? + "\n";
    fs::write(out, json).with_context(|| format!("writing {}", out.display()))
}

/// The source that lists `release`; refused where its `.ipa` is another version than its tag.
pub fn source(release: &Release) -> Result<Source> {
    let ipa = release.ipa;
    if release.tag != format!("v{}", ipa.version) {
        bail!(
            "the .ipa is WaOS {}, not the release {}",
            ipa.version,
            release.tag
        );
    }
    let files = format!("{DOWNLOADS}{}/", release.tag);
    let icon_url = format!("{files}{}", icon_name(&ipa.version));
    Ok(Source {
        name: "WaOS".to_owned(),
        identifier: "dev.waos.altstore".to_owned(),
        website: "https://waos.app".to_owned(),
        icon_url: icon_url.clone(),
        apps: vec![StoreApp {
            name: "WaOS".to_owned(),
            bundle_identifier: ipa.bundle_identifier.clone(),
            developer_name: "WaOS".to_owned(),
            localized_description: DESCRIPTION.to_owned(),
            icon_url,
            category: "utilities".to_owned(),
            app_permissions: AppPermissions {
                entitlements: ipa.entitlements.clone(),
                privacy: ipa.usage_descriptions.clone(),
            },
            versions: vec![AppVersion {
                version: ipa.version.clone(),
                build_version: ipa.build_version.clone(),
                date: release.date.to_owned(),
                download_url: format!("{files}{}", ipa_name(&ipa.version)),
                size: ipa.size,
                min_os_version: ipa.minimum_os_version.clone(),
            }],
        }],
    })
}

/// The `.ipa`'s name on the release, as `release-app.yml` attaches it.
fn ipa_name(version: &str) -> String {
    format!("WaOS-{version}-ios.ipa")
}

/// The icon's name on the release, as `release-app.yml` attaches it.
fn icon_name(version: &str) -> String {
    format!("WaOS-{version}-icon.png")
}
