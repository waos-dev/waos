//! A removal over WaOS's files: each owner forgets its part of the app, the record goes last, and
//! the app's own settings take no change meanwhile. An install from a listing is under way from
//! its call with the listing's name and icon. The apps WaOS carries are installed built in as it
//! starts, and a start carrying another version replaces one.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use waos_capabilities::{AuditDay, Setting};
use waos_package::{ListedProgram, ProgramId, SigningKey};

use crate::built_in_apps::BuiltInApp;
use crate::packages::RemoveError;
use crate::permissions::SettingsError;
use crate::sources::Source;
use crate::testing::packages::write_package;
use crate::testing::{self, Setup, installs};
use crate::{Stores, WaOS};

const NOTES: &str = "dev.example.notes";

fn notes() -> ProgramId {
    NOTES.parse().unwrap()
}

/// A WaOS over files in `folder`'s `store`, with notes installed, and something of it kept by
/// every other owner: its own folders, a setting of its own, and a day.
fn with_notes_kept_everywhere(folder: &Path) -> WaOS {
    let setup = Setup::on_files(folder, tokio::runtime::Handle::current());
    let app_folders = setup.config.app_folders.clone();
    let waos = testing::start_with_no_windows(setup);
    let key = SigningKey::generate();
    let package = write_package(
        folder,
        NOTES,
        "Notes",
        "1.0.0",
        installs::EMPTY_COMPONENT,
        &key,
    );
    installs::install_package(&waos.handle(), &package);
    let folders = testing::app_folders(&app_folders, &notes());
    fs::write(folders.data.join("notes.txt"), "the app's").unwrap();
    (waos.handle().settings().unwrap())
        .change(&notes(), |settings| {
            settings.clipboard_read = Setting::Own(true)
        })
        .unwrap();
    let day = AuditDay::starting(UNIX_EPOCH + Duration::from_secs(20_407 * 24 * 60 * 60));
    testing::keep_day(&waos.handle(), &notes(), &day);
    assert!(
        !testing::days_kept(&waos.handle(), &notes()).is_empty(),
        "a day is kept"
    );
    waos
}

/// Every file and folder under `folder` whose path names `app`.
fn paths_naming(folder: &Path, app: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut named = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.to_string_lossy().contains(app) {
            named.push(path.clone());
        }
        if path.is_dir() {
            named.extend(paths_naming(&path, app));
        }
    }
    named
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_leaves_nothing_of_the_app_in_any_owners_folder() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_notes_kept_everywhere(folder.path());
    let store = folder.path().join("store");
    assert!(
        !paths_naming(&store, NOTES).is_empty(),
        "each owner keeps its part"
    );

    waos.handle()
        .packages()
        .unwrap()
        .remove(&notes())
        .await
        .expect("it is removed");

    assert!(waos.handle().packages().unwrap().get(&notes()).is_none());
    assert_eq!(paths_naming(&store, NOTES), Vec::<PathBuf>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_cut_short_leaves_the_app_installed_to_remove_again() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_notes_kept_everywhere(folder.path());
    let own_settings = folder
        .path()
        .join("store/settings/apps")
        .join(format!("{NOTES}.toml"));
    // A folder where the app's settings file is, which removing a file cannot take.
    fs::remove_file(&own_settings).unwrap();
    fs::create_dir_all(own_settings.join("in the way")).unwrap();

    let cut_short = waos.handle().packages().unwrap().remove(&notes()).await;

    assert!(
        matches!(cut_short, Err(RemoveError::Forgetting(_))),
        "{cut_short:?}"
    );
    assert!(
        waos.handle().packages().unwrap().get(&notes()).is_some(),
        "still installed"
    );
    fs::remove_dir_all(&own_settings).unwrap();
    waos.handle()
        .packages()
        .unwrap()
        .remove(&notes())
        .await
        .expect("removed again");
    assert!(waos.handle().packages().unwrap().get(&notes()).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_apps_own_settings_take_no_change_while_it_is_removed() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_notes_kept_everywhere(folder.path());
    let handle = waos.handle();

    let removal = handle.packages().unwrap().remove(&notes());
    let refused = (handle.settings().unwrap()).change(&notes(), |settings| {
        settings.clipboard_read = Setting::Own(false)
    });

    assert!(
        matches!(refused, Err(SettingsError::Removing(_))),
        "{refused:?}"
    );
    removal.await.expect("it is removed");
}

/// As Android's launcher shows an app its installer puts in by the label and icon the session was
/// given: the listing's name, and its icon as the sources keep it from when the listing was shown.
#[tokio::test(flavor = "multi_thread")]
async fn an_install_from_a_listing_is_under_way_from_its_call_with_the_listings_name_and_icon() {
    let folder = tempfile::tempdir().unwrap();
    let source: Source = "example.com/apps".parse().unwrap();
    let icon = b"the listing's icon".to_vec();
    let stores = Stores::in_memory(Vec::new());
    let icon_url = source.picture_url("notes.png").unwrap();
    stores.sources.keep_picture(&icon_url, &icon).unwrap();
    let setup = Setup::for_tests(folder.path(), stores, tokio::runtime::Handle::current());
    let waos = testing::start_with_no_windows(setup);
    let version = "1.0.0".parse().unwrap();
    let mut listed = ListedProgram::new(notes(), "Notes", version, "notes.wapk", [0; 32]);
    listed.icon = Some("notes.png".to_owned());

    let packages = waos.handle().packages().unwrap();
    let _downloading = packages.install_listed(&source, &listed);
    let sessions = packages.installing().borrow().clone();

    let [session] = &sessions[..] else {
        panic!("one install under way: {sessions:?}");
    };
    assert_eq!(session.app, notes());
    assert_eq!(session.name.as_deref(), Some("Notes"));
    assert_eq!(session.icon.as_deref(), Some(&icon[..]));
}

/// A WaOS over files in `folder`, carrying `built_in`, its built-in apps.
fn started_carrying(folder: &Path, built_in: Vec<BuiltInApp>) -> WaOS {
    let mut setup = Setup::on_files(folder, tokio::runtime::Handle::current());
    setup.config.built_in_apps = built_in;
    testing::start_with_no_windows(setup)
}

/// Notes at `version`, as WaOS carries it, signed with `key`, written in `folder`.
fn carried_notes(folder: &Path, version: &str, key: &SigningKey) -> BuiltInApp {
    let packages = folder.join(format!("carried-{version}"));
    fs::create_dir_all(&packages).unwrap();
    let package = write_package(
        &packages,
        NOTES,
        "Notes",
        version,
        installs::EMPTY_COMPONENT,
        key,
    );
    BuiltInApp {
        id: notes(),
        package,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_waos_carries_is_installed_built_in_as_it_starts() {
    let folder = tempfile::tempdir().unwrap();
    let carried = carried_notes(folder.path(), "1.0.0", &SigningKey::generate());

    let waos = started_carrying(folder.path(), vec![carried]);

    let packages = waos.handle().packages().unwrap();
    let installed = packages
        .get(&notes())
        .expect("it is installed as WaOS starts");
    assert!(packages.is_built_in(&notes()));
    assert_eq!(installed.manifest.version().to_string(), "1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_carrying_another_version_of_a_built_in_app_replaces_it() {
    let folder = tempfile::tempdir().unwrap();
    let key = SigningKey::generate();
    let first = started_carrying(
        folder.path(),
        vec![carried_notes(folder.path(), "1.0.0", &key)],
    );
    first.shut_down().await;
    drop(first);

    let updated = started_carrying(
        folder.path(),
        vec![carried_notes(folder.path(), "1.1.0", &key)],
    );

    let installed = updated.handle().packages().unwrap().get(&notes()).unwrap();
    assert_eq!(installed.manifest.version().to_string(), "1.1.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_no_longer_carries_an_app_leaves_it_an_app_like_any_other() {
    let folder = tempfile::tempdir().unwrap();
    let carried = carried_notes(folder.path(), "1.0.0", &SigningKey::generate());
    let first = started_carrying(folder.path(), vec![carried]);
    first.shut_down().await;
    drop(first);

    let later = started_carrying(folder.path(), Vec::new());

    let packages = later.handle().packages().unwrap();
    assert!(packages.get(&notes()).is_some(), "it stays installed");
    assert!(!packages.is_built_in(&notes()));
    packages.remove(&notes()).await.expect("it is removed");
}
