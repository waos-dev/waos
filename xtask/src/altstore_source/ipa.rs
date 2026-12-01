//! What a source says of an `.ipa`, read from it: the app's Info.plist, and the entitlements its
//! executable's code signature carries, read from the Mach-O itself as `codesign -d --entitlements`
//! reads them, so it needs no macOS.
//!
//! The invariant a later editor will break: an executable is a thin 64-bit Mach-O, as Waft builds
//! one for `aarch64-apple-ios`; a universal one is refused rather than read as unsigned.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};
use plist::{Dictionary, Value};
use zip::ZipArchive;

/// A Mach-O's magic, a 64-bit one in little-endian order, and its header's size.
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MACH_HEADER_64_SIZE: usize = 32;
/// The load command that says where the code signature is (`loader.h`).
const LC_CODE_SIGNATURE: u32 = 0x1d;
/// The code signature's blobs' magics, big-endian (`cs_blobs.h` in Apple's xnu).
const CSMAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
const CSMAGIC_EMBEDDED_ENTITLEMENTS: u32 = 0xfade_7171;

/// What a source lists of an app, from its `.ipa`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ipa {
    /// The `.ipa`'s size, in bytes.
    pub size: u64,
    pub bundle_identifier: String,
    /// `CFBundleShortVersionString`.
    pub version: String,
    /// `CFBundleVersion`.
    pub build_version: String,
    /// `MinimumOSVersion`.
    pub minimum_os_version: String,
    /// Each Info.plist key that ends in `UsageDescription`, with its sentence.
    pub usage_descriptions: BTreeMap<String, String>,
    /// The keys of the entitlements the executable's signature carries.
    pub entitlements: BTreeSet<String>,
}

/// The app in the `.ipa` at `path`, which holds one, as `Payload/<name>.app`.
pub fn read_ipa(path: &Path) -> Result<Ipa> {
    let size = fs::metadata(path)?.len();
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let app = app_folder(&archive)?;
    let info: Dictionary = plist::from_bytes(&entry(&mut archive, &format!("{app}Info.plist"))?)
        .context("reading the app's Info.plist")?;
    let executable = text(&info, "CFBundleExecutable")?;
    let binary = entry(&mut archive, &format!("{app}{executable}"))?;
    Ok(Ipa {
        size,
        bundle_identifier: text(&info, "CFBundleIdentifier")?,
        version: text(&info, "CFBundleShortVersionString")?,
        build_version: text(&info, "CFBundleVersion")?,
        minimum_os_version: text(&info, "MinimumOSVersion")?,
        usage_descriptions: usage_descriptions(&info),
        entitlements: entitlements(&binary).context("reading the executable's entitlements")?,
    })
}

/// `Payload/<name>.app/`, the one app the archive holds.
fn app_folder(archive: &ZipArchive<File>) -> Result<String> {
    let apps: BTreeSet<&str> = archive
        .file_names()
        .filter_map(|name| {
            let (app, _) = name.strip_prefix("Payload/")?.split_once('/')?;
            app.ends_with(".app").then_some(app)
        })
        .collect();
    match apps.into_iter().collect::<Vec<_>>().as_slice() {
        [app] => Ok(format!("Payload/{app}/")),
        apps => bail!("an .ipa holds one Payload/<name>.app, this holds {apps:?}"),
    }
}

fn entry(archive: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>> {
    let mut file = archive
        .by_name(name)
        .with_context(|| format!("the .ipa has no {name}"))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn text(info: &Dictionary, key: &str) -> Result<String> {
    match info.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => bail!("the app's Info.plist has no {key}"),
    }
}

fn usage_descriptions(info: &Dictionary) -> BTreeMap<String, String> {
    info.iter()
        .filter(|(key, _)| key.ends_with("UsageDescription"))
        .filter_map(|(key, value)| Some((key.clone(), value.as_string()?.to_owned())))
        .collect()
}

/// The keys of the entitlements `binary`'s code signature carries: none where it is unsigned, or
/// signed asking for none.
pub(super) fn entitlements(binary: &[u8]) -> Result<BTreeSet<String>> {
    let Some(signature) = code_signature(binary)? else {
        return Ok(BTreeSet::new());
    };
    let Some(xml) = embedded_entitlements(signature)? else {
        return Ok(BTreeSet::new());
    };
    let entitlements: Dictionary = plist::from_bytes(xml)?;
    Ok(entitlements.keys().cloned().collect())
}

/// The code signature `binary`'s `LC_CODE_SIGNATURE` points at, if it has one.
fn code_signature(binary: &[u8]) -> Result<Option<&[u8]>> {
    if little_endian(binary, 0)? != MH_MAGIC_64 {
        bail!("the executable is not a thin 64-bit Mach-O");
    }
    let commands = little_endian(binary, 16)?;
    let mut command = MACH_HEADER_64_SIZE;
    for _ in 0..commands {
        if little_endian(binary, command)? == LC_CODE_SIGNATURE {
            let offset = little_endian(binary, command + 8)? as usize;
            let size = little_endian(binary, command + 12)? as usize;
            return Ok(Some(bytes(binary, offset, size)?));
        }
        command += little_endian(binary, command + 4)? as usize;
    }
    Ok(None)
}

/// The XML of the embedded-entitlements blob of `signature`, a code signature's super blob.
fn embedded_entitlements(signature: &[u8]) -> Result<Option<&[u8]>> {
    if big_endian(signature, 0)? != CSMAGIC_EMBEDDED_SIGNATURE {
        bail!("the code signature is not an embedded signature");
    }
    let blobs = big_endian(signature, 8)? as usize;
    for index in 0..blobs {
        let blob = big_endian(signature, 12 + index * 8 + 4)? as usize;
        if big_endian(signature, blob)? == CSMAGIC_EMBEDDED_ENTITLEMENTS {
            let length = big_endian(signature, blob + 4)? as usize;
            let xml = length
                .checked_sub(8)
                .context("an entitlements blob shorter than its header")?;
            return Ok(Some(bytes(signature, blob + 8, xml)?));
        }
    }
    Ok(None)
}

fn bytes(data: &[u8], offset: usize, length: usize) -> Result<&[u8]> {
    offset
        .checked_add(length)
        .and_then(|end| data.get(offset..end))
        .context("the executable ends before what its headers point at")
}

fn little_endian(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(data, offset, 4)?.try_into()?))
}

fn big_endian(data: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(bytes(data, offset, 4)?.try_into()?))
}
