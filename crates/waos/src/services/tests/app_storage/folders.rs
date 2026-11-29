//! Each app's own folders: made at its first run in app storage's own folder, kept across an
//! install of its id, and gone once app storage forgets the app.

use std::fs;

use crate::services::app_storage::AppStorage;
use crate::services::tests::support::{block_on, install, packages, write_package};
use waos_package::{ProgramId, SigningKey};

const TRIANGLE: &str = "dev.example.triangle";

fn triangle() -> ProgramId {
    TRIANGLE.parse().unwrap()
}

#[test]
fn a_programs_own_folders_are_made_at_its_first_run_and_kept_across_its_install() {
    let scratch = tempfile::tempdir().unwrap();
    let directory = scratch.path().join("store");
    let storage = AppStorage::new(&directory);
    let folders = storage.folders(&triangle()).unwrap();
    let own = directory.join("app-storage").join(TRIANGLE);
    assert_eq!(folders.data, own.join("data"));
    assert_eq!(folders.cache, own.join("cache"));
    fs::write(folders.data.join("notes.txt"), "kept").unwrap();

    let packages = packages(&directory);
    let package = write_package(scratch.path(), TRIANGLE, "1.0.0", &SigningKey::generate());
    block_on(install(&packages, &package)).unwrap();

    let reopened = AppStorage::new(&directory);
    assert_eq!(reopened.folders(&triangle()).unwrap(), folders);
    assert_eq!(fs::read(folders.data.join("notes.txt")).unwrap(), b"kept");
}

#[test]
fn a_forgotten_programs_own_folders_are_gone() {
    let scratch = tempfile::tempdir().unwrap();
    let storage = AppStorage::new(scratch.path());
    let folders = storage.folders(&triangle()).unwrap();
    fs::write(folders.data.join("notes.txt"), "the app's").unwrap();

    storage.forget(&triangle()).unwrap();

    assert!(!storage.keeps_folders_of(&triangle()));
    storage
        .forget(&triangle())
        .expect("forgetting an app with no folders is nothing");
}
