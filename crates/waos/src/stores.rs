//! Where each of WaOS's domains keeps what it owns ([`Stores`]), which the one startup
//! (`startup`) opens the domains over: WaOS's files in its store's directory, or memory alone for
//! a test, so a test and the product assemble the domains the same way.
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
    /// The stores of a WaOS kept in `folder`, its store's directory.
    pub fn files(folder: &Path) -> Result<Stores> {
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
    use std::path::{Path, PathBuf};

    use crate::app_instances::{OpenConfiguration, OpenedFor};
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
