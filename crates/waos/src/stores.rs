//! Where each of WaOS's domains keeps what it owns ([`Stores`]), which the one startup
//! (`startup`) opens the domains over: WaOS's files in its store's directory, or memory alone for
//! a test, so a test and the product assemble the domains the same way.
//!
//! On disk, each store keeps a folder of its own in WaOS's store directory, which no other writes
//! in, and removes only what it wrote: the package manager's `packages/`, Permissions'
//! `settings/`, the sources' `sources/` and the activity record's `activity/`, beside app
//! storage's `app-storage/`. What an earlier WaOS kept there, before each had its own folder, is
//! neither read, moved nor deleted: said once as WaOS starts, and left for the user to delete.
//!
//! The invariant: a domain reaches what it keeps only through its store here, so a WaOS over
//! [`Stores::in_memory`] writes none of it to disk.

use std::path::Path;
use std::sync::Arc;

use crate::services::activity::{ActivityFiles, ActivityStore};
use crate::services::packages::{InstalledAppsFiles, InstalledAppsStore};
use crate::services::permissions::{SettingsFiles, SettingsStore};
use crate::services::sources::{SourcesFile, SourcesStore};
use anyhow::{Context as _, Result};

/// What an earlier WaOS kept at the top of its store directory, before each store had a folder of
/// its own there.
const EARLIER_LAYOUT: [&str; 6] = [
    "programs",
    "removing",
    "audit",
    "pictures",
    "settings.toml",
    "sources.toml",
];

/// Where each domain keeps what it owns.
pub struct Stores {
    /// The package manager's installed apps.
    pub installed_apps: Arc<dyn InstalledAppsStore>,
    /// Permissions' settings: what the user lets each app use.
    pub settings: Arc<dyn SettingsStore>,
    /// The sources the user added, and the pictures read from them.
    pub sources: Arc<dyn SourcesStore>,
    /// What each app did.
    pub activity: Arc<dyn ActivityStore>,
}

impl Stores {
    /// The stores of a WaOS kept in `folder`, its store's directory. What an earlier WaOS kept
    /// there is left as it is, and said.
    pub fn files(folder: &Path) -> Result<Stores> {
        say_what_an_earlier_waos_left(folder);
        let installed_apps = InstalledAppsFiles::open(folder)
            .with_context(|| format!("opening the apps installed at {}", folder.display()))?;
        Ok(Stores {
            installed_apps: Arc::new(installed_apps),
            settings: Arc::new(SettingsFiles::new(folder)),
            sources: Arc::new(SourcesFile::new(folder)),
            activity: Arc::new(ActivityFiles::new(folder)),
        })
    }
}

/// Says, to whoever subscribes to `tracing`'s events, what an earlier WaOS kept in `folder`, which
/// no store reads.
fn say_what_an_earlier_waos_left(folder: &Path) {
    let left: Vec<&str> = (EARLIER_LAYOUT.into_iter())
        .filter(|name| folder.join(name).exists())
        .collect();
    if !left.is_empty() {
        tracing::warn!(
            "{} holds what an earlier WaOS kept ({}), which this WaOS does not read; it may be deleted",
            folder.display(),
            left.join(", ")
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
mod in_memory {
    use crate::services::activity::ActivityInMemory;
    use crate::services::packages::{AppInMemory, InstalledAppsInMemory};
    use crate::services::permissions::SettingsInMemory;
    use crate::services::sources::SourcesInMemory;

    use super::*;

    impl Stores {
        /// Stores that keep everything in memory, with `apps` installed already.
        pub fn in_memory(apps: Vec<AppInMemory>) -> Stores {
            Stores {
                installed_apps: Arc::new(InstalledAppsInMemory::with(apps)),
                settings: Arc::new(SettingsInMemory::default()),
                sources: Arc::new(SourcesInMemory::default()),
                activity: Arc::new(ActivityInMemory::default()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::app_instances::{OpenConfiguration, OpenedFor};
    use crate::services::sources::Source;
    use crate::testing::Setup;
    use crate::testing::installs;
    use crate::testing::start_with_no_windows;

    const FOREVER: &str = "dev.example.forever";

    /// Every file under `folder`, at any depth; none of the folders.
    fn files_under(folder: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut files = Vec::new();
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                files.extend(files_under(&entry.path()));
            } else {
                files.push(entry.path());
            }
        }
        files
    }

    /// What each file under `folder` holds, by its path, at any depth.
    fn contents_under(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        (files_under(folder).into_iter())
            .map(|file| {
                let contents = fs::read(&file).unwrap();
                (file, contents)
            })
            .collect()
    }

    /// A store directory in `store` as an earlier WaOS left it: an app installed with its
    /// settings and own folders in one folder, the global settings, the sources and a picture
    /// at the top, a day, and a removal a crash cut short.
    fn earlier_layout(store: &Path) {
        let app = store.join("programs/dev.example.notes");
        fs::create_dir_all(app.join("1.0.0-Xk3q9a")).unwrap();
        fs::write(app.join("current"), "1.0.0-Xk3q9a").unwrap();
        fs::write(
            app.join("1.0.0-Xk3q9a/manifest.toml"),
            "an earlier manifest",
        )
        .unwrap();
        fs::write(app.join("settings.toml"), "clipboard-read = true\n").unwrap();
        fs::create_dir_all(app.join("data")).unwrap();
        fs::write(app.join("data/notes.txt"), "the app's").unwrap();
        fs::write(store.join("settings.toml"), "clipboard-read = false\n").unwrap();
        fs::write(store.join("sources.toml"), "sources = [\"example.com\"]\n").unwrap();
        fs::create_dir_all(store.join("pictures")).unwrap();
        fs::write(store.join("pictures/0a1b"), "a picture").unwrap();
        fs::create_dir_all(store.join("audit/dev.example.notes")).unwrap();
        fs::write(
            store.join("audit/dev.example.notes/2025-11-15.postcard"),
            "a day",
        )
        .unwrap();
        fs::create_dir_all(store.join("removing/dev.example.gone")).unwrap();
        fs::write(store.join("removing/dev.example.gone/current"), "gone").unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_an_earlier_waos_left_is_left_as_it_was_and_waos_starts_empty() {
        let folder = tempfile::tempdir().unwrap();
        let store = folder.path().join("store");
        earlier_layout(&store);
        let left = contents_under(&store);
        let mut setup = Setup::on_files(folder.path(), tokio::runtime::Handle::current());
        let first: Source = "github.com/example/triangle".parse().unwrap();
        setup.config.first_sources = vec![first.clone()];

        let waos = start_with_no_windows(setup);

        assert!(
            waos.handle().packages().unwrap().installed().is_empty(),
            "nothing installed"
        );
        assert_eq!(
            waos.handle().sources().unwrap().list(),
            [first],
            "the sources it comes with"
        );
        let global = waos.handle().settings().unwrap().global().unwrap();
        assert!(global.clipboard_read, "the global settings as they start");
        let now = contents_under(&store);
        let kept: BTreeMap<_, _> = (now.into_iter())
            .filter(|(path, _)| left.contains_key(path))
            .collect();
        assert_eq!(kept, left, "neither moved, changed nor deleted");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_app_kept_in_memory_starts_from_its_build_with_no_file_in_the_store() {
        let folder = tempfile::tempdir().unwrap();
        let app = installs::built_app(waos_test_programs::FOREVER, FOREVER, "Forever");
        let runtime = tokio::runtime::Handle::current();
        let setup = Setup::in_memory(folder.path(), vec![app], runtime);
        let app_folders = setup.config.app_folders.clone();
        let started = start_with_no_windows(setup);

        let id = FOREVER.parse().unwrap();
        let configuration = OpenConfiguration::new(OpenedFor::User);
        started
            .services()
            .app_instances
            .open(&id, configuration)
            .await
            .expect("it opens");

        assert!(
            started.services().app_instances.instance(&id).is_some(),
            "it runs"
        );
        assert_eq!(files_under(&app_folders), Vec::<PathBuf>::new());
    }
}
