use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use super::ipa::entitlements;
use super::{Ipa, Release, source};

const MEMORY_LIMIT: &str = "com.apple.developer.kernel.increased-memory-limit";

fn ipa() -> Ipa {
    Ipa {
        size: 33_665_162,
        bundle_identifier: "dev.waos.app".to_owned(),
        version: "0.9.0".to_owned(),
        build_version: "0.9.0".to_owned(),
        minimum_os_version: "15.0".to_owned(),
        usage_descriptions: BTreeMap::from([(
            "NSCameraUsageDescription".to_owned(),
            "Programs you allow can use the camera.".to_owned(),
        )]),
        entitlements: BTreeSet::from([MEMORY_LIMIT.to_owned(), "get-task-allow".to_owned()]),
    }
}

#[test]
fn the_source_lists_the_release_its_files_under_its_tag_and_everything_altstore_checks() {
    let ipa = ipa();
    let release = Release {
        tag: "v0.9.0",
        date: "2026-12-01T12:00:00Z",
        ipa: &ipa,
    };

    let written = serde_json::to_value(source(&release).unwrap()).unwrap();

    let icon = "https://download.waos.app/v0.9.0/WaOS-0.9.0-icon.png";
    assert_eq!(
        written,
        json!({
            "name": "WaOS",
            "identifier": "dev.waos.altstore",
            "website": "https://waos.app",
            "iconURL": icon,
            "apps": [{
                "name": "WaOS",
                "bundleIdentifier": "dev.waos.app",
                "developerName": "WaOS",
                "localizedDescription": super::DESCRIPTION,
                "iconURL": icon,
                "category": "utilities",
                "appPermissions": {
                    "entitlements": ["com.apple.developer.kernel.increased-memory-limit", "get-task-allow"],
                    "privacy": {"NSCameraUsageDescription": "Programs you allow can use the camera."}
                },
                "versions": [{
                    "version": "0.9.0",
                    "buildVersion": "0.9.0",
                    "date": "2026-12-01T12:00:00Z",
                    "downloadURL": "https://download.waos.app/v0.9.0/WaOS-0.9.0-ios.ipa",
                    "size": 33_665_162,
                    "minOSVersion": "15.0"
                }]
            }]
        })
    );
}

#[test]
fn an_ipa_of_another_version_than_the_tag_is_refused() {
    let ipa = ipa();
    let release = Release {
        tag: "v1.0.0",
        date: "2026-12-01T12:00:00Z",
        ipa: &ipa,
    };

    let refused = source(&release).unwrap_err();

    assert_eq!(
        refused.to_string(),
        "the .ipa is WaOS 0.9.0, not the release v1.0.0"
    );
}

#[test]
fn the_entitlements_are_read_from_the_executables_code_signature() {
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>{MEMORY_LIMIT}</key><true/><key>get-task-allow</key><true/></dict></plist>"#
    );

    let read = entitlements(&mach_o(Some(xml.as_bytes()))).unwrap();

    assert_eq!(
        read,
        BTreeSet::from([MEMORY_LIMIT.to_owned(), "get-task-allow".to_owned()])
    );
}

#[test]
fn an_unsigned_executable_asks_for_no_entitlements() {
    assert_eq!(entitlements(&mach_o(None)).unwrap(), BTreeSet::new());
}

/// A thin 64-bit Mach-O with no code but, where `entitlements` are given, a code signature whose
/// one blob carries them, laid out as `loader.h` and `cs_blobs.h` say.
fn mach_o(entitlements: Option<&[u8]>) -> Vec<u8> {
    const COMMAND_SIZE: u32 = 16;
    let mut binary = Vec::new();
    binary.extend(0xfeed_facf_u32.to_le_bytes());
    binary.extend([0; 12]);
    binary.extend(u32::from(entitlements.is_some()).to_le_bytes());
    binary.extend(COMMAND_SIZE.to_le_bytes());
    binary.extend([0; 8]);
    let Some(entitlements) = entitlements else {
        return binary;
    };
    let signature_offset = binary.len() as u32 + COMMAND_SIZE;
    let blob_offset = 12 + 8;
    let blob_length = 8 + entitlements.len() as u32;
    let signature_length = blob_offset + blob_length;
    binary.extend(0x1d_u32.to_le_bytes());
    binary.extend(COMMAND_SIZE.to_le_bytes());
    binary.extend(signature_offset.to_le_bytes());
    binary.extend(signature_length.to_le_bytes());
    binary.extend(0xfade_0cc0_u32.to_be_bytes());
    binary.extend(signature_length.to_be_bytes());
    binary.extend(1_u32.to_be_bytes());
    binary.extend(5_u32.to_be_bytes());
    binary.extend(blob_offset.to_be_bytes());
    binary.extend(0xfade_7171_u32.to_be_bytes());
    binary.extend(blob_length.to_be_bytes());
    binary.extend(entitlements);
    binary
}
