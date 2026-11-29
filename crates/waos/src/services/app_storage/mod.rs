//! App storage: each app's own folders, `data` and `cache`, which it sees at `/data` and `/cache`
//! ([`AppStorage`]), as Android keeps each app's data directory. They are files by their nature,
//! so app storage has no store of its own: it keeps them in its own folder of WaOS's store
//! directory, `app-storage/`, which nothing else writes in.
//!
//! ```text
//! <directory>/
//!   app-storage/
//!     dev.example.triangle/
//!       data/  cache/
//! ```
//!
//! The invariant a later editor will break: an app's own folders are made at its first run, and
//! nothing but [`AppStorage::forget`] removes them, as the app is removed: an install of its id
//! keeps them, and no other owner reaches into this folder.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use waos_capabilities::ProgramFolders;
use waos_package::ProgramId;

/// App storage's own folder, in WaOS's store directory.
const APP_STORAGE: &str = "app-storage";

/// The app's own folders, in its folder: what it keeps, and what it keeps that may be thrown
/// away.
const DATA: &str = "data";
const CACHE: &str = "cache";

/// Each app's own folders, in WaOS's store directory. Clones are the same.
#[derive(Clone)]
pub struct AppStorage {
    apps: PathBuf,
}

impl AppStorage {
    /// The apps' own folders in app storage's folder of `directory`, WaOS's store directory.
    pub fn new(directory: &Path) -> AppStorage {
        AppStorage {
            apps: directory.join(APP_STORAGE),
        }
    }

    /// The app `id`'s own folders, made where they are not yet: at its first run.
    pub fn folders(&self, id: &ProgramId) -> io::Result<ProgramFolders> {
        let app = self.app_folder(id);
        let folders = ProgramFolders {
            data: app.join(DATA),
            cache: app.join(CACHE),
        };
        for folder in [&folders.data, &folders.cache] {
            fs::create_dir_all(folder).map_err(|error| at(folder, error))?;
        }
        Ok(folders)
    }

    /// Whether the app `id` has its own folders: it ran.
    pub fn keeps_folders_of(&self, id: &ProgramId) -> bool {
        self.app_folder(id).is_dir()
    }

    /// Removes the app `id`'s own folders, with everything it kept in them, as it is removed;
    /// nothing for an app that never ran.
    pub fn forget(&self, id: &ProgramId) -> io::Result<()> {
        let app = self.app_folder(id);
        match fs::remove_dir_all(&app) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(at(&app, error)),
            _ => Ok(()),
        }
    }

    fn app_folder(&self, id: &ProgramId) -> PathBuf {
        self.apps.join(id.as_str())
    }
}

/// `error`, naming the folder `folder` it happened at.
fn at(folder: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", folder.display()))
}
