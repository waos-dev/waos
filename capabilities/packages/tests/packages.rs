use std::sync::Arc;

use waos_cap_files::HostDirectory;
use waos_cap_packages::{DirPackageStore, PackageError, PackageStore, ScopedPackageStore};
use waos_kernel::RevokeGate;

#[tokio::test]
async fn dir_store_and_scoped_store_enforce_allowlist_and_revocation() {
    let tmp = tempfile::tempdir().unwrap();
    let pkg_a = tmp.path().join("alpha");
    let pkg_b = tmp.path().join("beta");
    std::fs::create_dir(&pkg_a).unwrap();
    std::fs::create_dir(&pkg_b).unwrap();

    std::fs::write(
        pkg_a.join("manifest.toml"),
        r#"
id = "alpha"
name = "Alpha"
default = "main"

[components.main]
entry = "main.wasm"

[components.helper]
entry = "helper.wasm"
"#,
    )
    .unwrap();

    std::fs::write(
        pkg_b.join("manifest.toml"),
        r#"
id = "beta"
name = "Beta"

[components.main]
entry = "main.wasm"
presentation = "window"
"#,
    )
    .unwrap();

    let dir = Arc::new(HostDirectory::open(tmp.path()).unwrap());
    let store = Arc::new(DirPackageStore::new(dir));

    assert_eq!(store.list().await.unwrap().len(), 2);

    let alpha = store.get("alpha").await.unwrap();
    assert_eq!(alpha.manifest.select_component(None).unwrap().0, "main");
    assert_eq!(
        alpha
            .manifest
            .select_component(Some("helper"))
            .unwrap()
            .1
            .entry,
        "helper.wasm"
    );

    let gate = RevokeGate::new();
    let scoped = ScopedPackageStore::allowlist(store, ["alpha".to_owned()], gate.token());
    assert_eq!(scoped.list().await.unwrap().len(), 1);
    assert!(scoped.get("alpha").await.is_ok());
    assert_eq!(
        scoped.get("beta").await.err(),
        Some(PackageError::NotFound("beta".to_owned()))
    );

    gate.revoke();
    assert_eq!(scoped.get("alpha").await.err(), Some(PackageError::Revoked));
}
