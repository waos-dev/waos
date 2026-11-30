//! The package manager: the apps installed on a WaOS device, and every change to them, as one unit
//! (Android's `PackageManagerService`). It is handed what it needs when it is made: where the apps
//! are kept ([`InstalledAppsStore`]: [`InstalledAppsFiles`] on disk, [`InstalledAppsInMemory`] for
//! tests) and a compiler ([`CodeCompiler`], the engine's); it knows nothing of what runs, sources,
//! UI or the engine. Installs in flight are sessions
//! ([`InstallSession`], Android's `PackageInstaller.Session`), fed a package's bytes from its first
//! byte.
//!
//! What a caller relies on:
//! 1. An app is always one whole version; a crash mid-change leaves the old or the new.
//! 2. What is checked is what is installed: a package's bytes are taken into the store's own
//!    file before anything reads them.
//! 3. An update comes from the same publisher, at a newer version.
//! 4. Installed means ready to open: an install ends once its code is compiled.
//! 5. Compiled code is a cache, compiled again whenever it cannot be used.
//! 6. Each change of an app is numbered ([`SequenceNumber`]), and a load answers the number of
//!    the version it read, so whoever runs apps can tell a start of an older version.
//! 7. Removing takes everything the store keeps with the app; what other owners keep of it, they
//!    forget as WaOS's removal asks them.
//! 8. Every change is announced: [`PackageManager::installed_changes`], the sessions, and the
//!    removals under way.
//! 9. Each session records who asked for it ([`Caller`]), and the name and icon its app shows by
//!    until it is installed, as whoever asked said them.
//!
//! Sessions of different callers do not touch each other, and the update check decides at commit;
//! a caller's newer session for an app replaces its own older one; a removal cancels all the app's
//! sessions. A session does not survive a restart: what it left is cleared when the store opens.

mod error;
mod installed;
#[cfg(any(test, feature = "test-support"))]
mod installed_apps_in_memory;
mod manager;
mod programs;
mod sessions;
mod store;

pub use error::{FolderError, InstallError, RemoveError};
pub use installed::{DevelopmentBuild, InstalledProgram, InstalledVersion, Origin};
#[cfg(any(test, feature = "test-support"))]
pub use installed_apps_in_memory::{AppInMemory, InstalledAppsInMemory};
#[cfg(test)]
pub use manager::ByteStream;
pub use manager::{CodeCompiler, PackageContent, PackageManager, SequenceNumber};
pub use programs::InstalledAppsFiles;
pub use sessions::{Caller, InstallProgress, InstallSession, InstallSessionInfo};
pub use store::InstalledAppsStore;
