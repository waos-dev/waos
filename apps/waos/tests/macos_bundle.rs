//! The signed macOS bundle runs under the hardened runtime, which refuses Wasmtime's compiled
//! code unless the bundle's entitlements allow it: without them every app fails to open with
//! "unable to make memory executable: Permission denied".

use std::fs;
use std::path::Path;

/// Whether the entitlements Waft signs the macOS bundle with grant `entitlement`.
fn bundle_grants(entitlement: &str) -> bool {
    let package_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest: toml::Table = fs::read_to_string(package_root.join("Cargo.toml"))
        .expect("Cargo.toml is readable")
        .parse()
        .expect("Cargo.toml is TOML");
    let entitlements_path = manifest["package"]["metadata"]["waft"]["macos"]["entitlements"]
        .as_str()
        .expect("package.metadata.waft.macos.entitlements names the bundle's entitlements");
    let entitlements = plist::Value::from_file(package_root.join(entitlements_path))
        .expect("the bundle's entitlements are a plist");
    entitlements
        .as_dictionary()
        .and_then(|dict| dict.get(entitlement))
        .and_then(plist::Value::as_boolean)
        .unwrap_or(false)
}

#[test]
fn compiled_code_may_be_made_executable_in_memory() {
    assert!(bundle_grants(
        "com.apple.security.cs.allow-unsigned-executable-memory"
    ));
}

#[test]
fn cached_code_files_may_be_mapped_executable() {
    assert!(bundle_grants(
        "com.apple.security.cs.disable-library-validation"
    ));
}
