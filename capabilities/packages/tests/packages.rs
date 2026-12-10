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

#[tokio::test]
async fn package_bin_dir_projects_all_components_and_enforces_readonly_and_revocation() {
    use waos_cap_files::{BackendNode, DirBackend, FileError, OpenOptions};
    use waos_cap_packages::PackageBinDir;

    let root = tempfile::tempdir().unwrap();
    let pkg_dir = root.path().join("suite");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::write(
        pkg_dir.join("manifest.toml"),
        r#"
id = "suite"
name = "Mixed Suite"

[components.ls]
entry = "bin/suite.wasm"
presentation = "terminal"

[components.cat]
entry = "bin/suite.wasm"
presentation = "terminal"

[components.editor]
entry = "bin/editor.wasm"
presentation = "window"
"#,
    )
    .unwrap();

    let dir_store = Arc::new(DirPackageStore::new(Arc::new(
        HostDirectory::open(root.path()).unwrap(),
    )));
    let gate = RevokeGate::new();
    let scoped = Arc::new(ScopedPackageStore::all(dir_store, gate.token()));
    let bin_dir = PackageBinDir::new(scoped);

    // Both terminal and window components are launchable from `/bin`.
    let names: Vec<String> = bin_dir
        .entries()
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["cat", "editor", "ls"]);

    // Opening `/bin/ls` returns a read-only virtual file pointing to `pkg://suite#ls`.
    let BackendNode::File(file) = bin_dir
        .open(
            "ls",
            OpenOptions {
                read: true,
                ..Default::default()
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected virtual file");
    };
    let content = String::from_utf8(file.read(0, 128).await.unwrap()).unwrap();
    assert_eq!(content, "pkg://suite#ls\n");

    // Mutating operations are refused.
    assert_eq!(
        bin_dir.remove_file("ls").await,
        Err(FileError::ReadOnlyFileSystem)
    );

    // Live revocation immediately blocks further directory queries.
    gate.revoke();
    assert_eq!(bin_dir.entries().await.err(), Some(FileError::Revoked));
}
