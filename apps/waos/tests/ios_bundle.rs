//! The iOS bundle's `Info.plist`, merged by Waft into the one it writes, lets WaOS have more than
//! one window on an iPad: without `UIApplicationSupportsMultipleScenes` UIKit makes no
//! `UIWindowScene` on request and every app falls back to a Deck tab.

use std::fs;
use std::path::Path;

/// The dictionary `package.metadata.waft.ios.info_plist` names.
fn ios_info_plist() -> plist::Dictionary {
    let package_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest: toml::Table = fs::read_to_string(package_root.join("Cargo.toml"))
        .expect("Cargo.toml is readable")
        .parse()
        .expect("Cargo.toml is TOML");
    let info_plist_path = manifest["package"]["metadata"]["waft"]["ios"]["info_plist"]
        .as_str()
        .expect("package.metadata.waft.ios.info_plist names the bundle's Info.plist");
    plist::Value::from_file(package_root.join(info_plist_path))
        .expect("the bundle's Info.plist is a plist")
        .into_dictionary()
        .expect("the Info.plist is a dictionary")
}

#[test]
fn an_ipad_may_show_more_than_one_window_scene() {
    let supports_multiple_scenes = ios_info_plist()
        .get("UIApplicationSceneManifest")
        .and_then(plist::Value::as_dictionary)
        .and_then(|manifest| manifest.get("UIApplicationSupportsMultipleScenes"))
        .and_then(plist::Value::as_boolean);

    assert_eq!(supports_multiple_scenes, Some(true));
}
