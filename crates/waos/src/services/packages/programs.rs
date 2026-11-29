//! The installed apps on disk ([`InstalledAppsFiles`]). Each has a folder under `programs/`, named
//! by its id, holding `current`, a file naming
//! the folder its package, or its development build, unpacked into; beside them, what other
//! owners keep there (the app's settings, Permissions', and its own folders, app storage's), which
//! this keeps and never reads. What an install came from is in the folder it unpacked into: a package's
//! `publisher.key`, or a development build's `development.sha256`, its component's SHA-256;
//! beside them its `code`, the folder the compiler writes its component's code into.
//!
//! The invariant a later editor will break: replacing `current` is the one step that changes
//! what is installed, and moving the app's folder out of `programs/` the one step that removes
//! it; the system does each whole. An install unpacks into a folder of its own, under a fresh name
//! (it is staged), before `current` names it (it is committed), and the folder of the version it
//! replaces is removed only after; a version's files never change once `current` names it, but
//! for its code folder, which the compiler alone writes; a removal moves the app's folder into
//! `removing/` before removing it there. So a crash at any point leaves the earlier install or the
//! new one, the app or none of it, and [`clear_unfinished`] removes what else it left.
//!
//! An installed version's icon is read once and kept while that version is installed
//! ([`InstalledIcons`]): every ask answers the same bytes, which whoever shows it decodes once, as
//! an image cache knows an image by its bytes' copy.
//!
//! ```text
//! <folder>/
//!   programs/
//!     dev.example.triangle/
//!       current           the name of the folder below that is installed
//!       1.2.0-Xk3q9a/     what the package unpacked to: manifest.toml, program.wasm, icon.png, publisher.key
//!         code/           the code compiled from program.wasm, a file per compiler
//!       .receiving-Pq2x   a package arriving, before it is opened
//!       settings.toml     Permissions', kept beside the versions and removed with the folder
//!       data/  cache/     the app's own folders, app storage's, the same
//!     dev.example.triangle.development/   its development install, an app of its own
//!   removing/             an app being removed, moved here whole first
//! ```

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};
use waos_package::{
    COMPONENT, ICON, MANIFEST, Manifest, PUBLISHER_KEY, Package, ProgramId, PublisherKey,
};

use crate::services::files::write_whole;
use crate::services::packages::error::{FolderError, InstallError, RemoveError};
use crate::services::packages::installed::{
    DevelopmentBuild, InstalledProgram, InstalledVersion, Origin,
};
use crate::services::packages::store::{InstalledAppsStore, StagedVersion};

/// The folder of installed apps, in the store's folder.
const PROGRAMS: &str = "programs";

/// Where an app being removed is moved to, in the store's folder, before it is removed.
const REMOVING: &str = "removing";

/// What a package being received is named with, in its app's folder.
const RECEIVING: &str = ".receiving-";

/// The file of a development install's component's SHA-256, in the folder it unpacked into, in
/// place of a package's `publisher.key`.
const DEVELOPMENT_SHA256: &str = "development.sha256";

/// The file naming the installed folder, in a program's folder.
const CURRENT: &str = "current";

/// The code folder, in the folder a version unpacked into: the code the engine compiles from its
/// component, which goes with the version.
pub(crate) const CODE: &str = "code";

/// What others keep in an app's folder, installed or not, which an install keeps and a removal
/// takes with the folder: Permissions' settings of the app and app storage's own folders.
const KEPT_BY_OTHERS: [&str; 3] = ["settings.toml", "data", "cache"];

/// The folder `current` names in `program`, a program's folder: the one its package unpacked
/// into; none when no version of it is installed.
fn installed_folder(program: &Path) -> Result<Option<PathBuf>, FolderError> {
    let current = program.join(CURRENT);
    let text = match fs::read_to_string(&current) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FolderError::io_at(&current)(error)),
    };
    let name = text.trim_end();
    if !is_one_name(name) {
        let reason = format!("{name:?} is not the name of a folder beside it");
        return Err(FolderError::unreadable_at(&current)(reason));
    }
    Ok(Some(program.join(name)))
}

/// The program installed in `program`: its manifest and where it came from, as its install
/// unpacked them; none when no version of it is installed.
fn read_installed(program: &Path) -> Result<Option<InstalledProgram>, FolderError> {
    let Some(folder) = installed_folder(program)? else {
        return Ok(None);
    };
    let manifest_path = folder.join(MANIFEST);
    let manifest_text =
        fs::read_to_string(&manifest_path).map_err(FolderError::io_at(&manifest_path))?;
    let manifest =
        Manifest::from_toml(&manifest_text).map_err(FolderError::unreadable_at(&manifest_path))?;
    Ok(Some(InstalledProgram {
        manifest,
        origin: read_origin(&folder)?,
    }))
}

/// Where the install unpacked in `folder` came from: the package its `publisher.key` names the
/// publisher of, or, with none, the development build its `development.sha256` names the
/// component of.
fn read_origin(folder: &Path) -> Result<Origin, FolderError> {
    let key_path = folder.join(PUBLISHER_KEY);
    match fs::read(&key_path) {
        Ok(key) => {
            let publisher =
                PublisherKey::from_bytes(&key).map_err(FolderError::unreadable_at(&key_path))?;
            return Ok(Origin::Package { publisher });
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(FolderError::io_at(&key_path)(error)),
    }
    let sha256_path = folder.join(DEVELOPMENT_SHA256);
    let sha256 = fs::read(&sha256_path).map_err(FolderError::io_at(&sha256_path))?;
    let component_sha256 = sha256.try_into().map_err(|_| {
        FolderError::unreadable_at(&sha256_path)("it is not the 32 bytes of a SHA-256")
    })?;
    Ok(Origin::Development { component_sha256 })
}

/// The icon of each app's installed version, by the app's folder, read the first time it is asked
/// for and kept until a commit replaces the version or a removal takes the app.
#[derive(Clone, Default)]
struct InstalledIcons(Arc<Mutex<HashMap<PathBuf, InstalledIcon>>>);

/// The icon of the version unpacked in `version`, a PNG's bytes; none where it has none.
struct InstalledIcon {
    version: PathBuf,
    png: Option<Arc<[u8]>>,
}

impl InstalledIcons {
    /// The icon of the version unpacked in `version`, the installed version of the app in
    /// `program`: the bytes kept for it, or else read from its folder and kept.
    fn of(&self, program: &Path, version: &Path) -> Result<Option<Arc<[u8]>>, FolderError> {
        let mut icons = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(kept) = icons.get(program)
            && kept.version == version
        {
            return Ok(kept.png.clone());
        }
        let png: Option<Arc<[u8]>> = read_icon(version)?.map(Arc::from);
        let icon = InstalledIcon {
            version: version.to_owned(),
            png: png.clone(),
        };
        icons.insert(program.to_owned(), icon);
        Ok(png)
    }

    /// Lets go of the icon of the app in `program`, whose installed version is replaced or gone.
    fn forget(&self, program: &Path) {
        let mut icons = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        icons.remove(program);
    }
}

/// The installed apps, kept in a folder on disk.
pub struct InstalledAppsFiles {
    programs: PathBuf,
    removing: PathBuf,
    icons: InstalledIcons,
}

impl InstalledAppsFiles {
    /// The apps installed in `folder`, made when it is not there yet. Clears what installs,
    /// receivings and removals a crash interrupted left; what cannot be cleared stays, unseen, and
    /// is said to whoever subscribes to `tracing`'s events.
    pub fn open(folder: &Path) -> Result<InstalledAppsFiles, FolderError> {
        let files = InstalledAppsFiles {
            programs: folder.join(PROGRAMS),
            removing: folder.join(REMOVING),
            icons: InstalledIcons::default(),
        };
        fs::create_dir_all(&files.programs).map_err(FolderError::io_at(&files.programs))?;
        files.clear_unfinished();
        Ok(files)
    }

    /// Removes what installs, receivings and removals a crash interrupted left: in each app's
    /// folder, and the apps being removed.
    fn clear_unfinished(&self) {
        for folder in self.program_folders() {
            if let Err(error) = clear_unfinished(&folder) {
                tracing::warn!("what an interrupted install left stays: {error}");
            }
        }
        if let Err(error) = remove_if_there(&self.removing) {
            tracing::warn!("what an interrupted removal left stays: {error}");
        }
    }

    fn program_folder(&self, id: &ProgramId) -> PathBuf {
        self.programs.join(id.as_str())
    }

    /// The folder `id`'s installed version is unpacked in; none when it has none, or it cannot be
    /// read, which is said to whoever subscribes.
    fn installed_folder(&self, id: &ProgramId) -> Option<PathBuf> {
        installed_folder(&self.program_folder(id)).unwrap_or_else(|error| {
            tracing::warn!("{id} cannot be read: {error}");
            None
        })
    }

    /// The folder of each app installed, or left by an interrupted install, and no other file the
    /// system or a person put there; none when the folder of apps cannot be read, which is said to
    /// whoever subscribes.
    fn program_folders(&self) -> Vec<PathBuf> {
        match fs::read_dir(&self.programs) {
            Ok(entries) => entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .collect(),
            Err(error) => {
                tracing::warn!("{}: {error}", self.programs.display());
                Vec::new()
            }
        }
    }
}

impl InstalledAppsStore for InstalledAppsFiles {
    fn apps(&self) -> Vec<InstalledProgram> {
        self.program_folders()
            .iter()
            .filter_map(|folder| match read_installed(folder) {
                Ok(program) => program,
                Err(error) => {
                    tracing::warn!("an installed app is left out: {error}");
                    None
                }
            })
            .collect()
    }

    fn app(&self, id: &ProgramId) -> Result<Option<InstalledProgram>, FolderError> {
        read_installed(&self.program_folder(id))
    }

    fn icon(&self, id: &ProgramId) -> Option<Arc<[u8]>> {
        let version = self.installed_folder(id)?;
        match self.icons.of(&self.program_folder(id), &version) {
            Ok(icon) => icon,
            Err(error) => {
                tracing::warn!("{id}'s icon cannot be read: {error}");
                None
            }
        }
    }

    fn version(&self, id: &ProgramId) -> Option<InstalledVersion> {
        let folder = self.installed_folder(id)?;
        Some(InstalledVersion::unpacked_in(&folder))
    }

    fn receiving_file(&self, app: &ProgramId) -> Result<NamedTempFile, FolderError> {
        let folder = self.program_folder(app);
        fs::create_dir_all(&folder).map_err(FolderError::io_at(&folder))?;
        tempfile::Builder::new()
            .prefix(RECEIVING)
            .tempfile_in(&folder)
            .map_err(FolderError::io_at(&folder))
    }

    fn stage(&self, package: &mut Package) -> Result<Box<dyn StagedVersion>, InstallError> {
        let program = InstalledProgram {
            manifest: package.manifest().clone(),
            origin: Origin::Package {
                publisher: *package.publisher(),
            },
        };
        let folder = self.program_folder(program.manifest.id());
        let unpack = |unpacked: &Path| Ok(package.unpack(unpacked)?);
        let staged = stage(&folder, program, &self.icons, unpack)?;
        Ok(Box::new(staged))
    }

    fn stage_development(
        &self,
        build: &DevelopmentBuild,
    ) -> Result<Box<dyn StagedVersion>, InstallError> {
        let folder = self.program_folder(&build.manifest.id().development());
        Ok(Box::new(stage_development(&folder, build, &self.icons)?))
    }

    fn remove(&self, id: &ProgramId) -> Result<(), RemoveError> {
        let program = self.program_folder(id);
        take_out(&program, id, &self.removing)?;
        self.icons.forget(&program);
        Ok(())
    }
}

/// A version unpacked into a folder of its own in its app's folder, beside the installed one,
/// until it is committed; dropped uncommitted, its folder goes.
struct StagedFolder {
    /// The app's folder, whose `current` names the installed version.
    program_folder: PathBuf,
    program: InstalledProgram,
    unpacked: TempDir,
    /// The store's icons, which let go of the replaced version's once this is committed.
    icons: InstalledIcons,
}

impl StagedVersion for StagedFolder {
    fn program(&self) -> &InstalledProgram {
        &self.program
    }

    fn files(&self) -> Option<InstalledVersion> {
        Some(InstalledVersion::unpacked_in(self.unpacked.path()))
    }

    /// `current` names it, then the version it replaced is removed. One that cannot be, as a file
    /// another process maps on Windows, stays for [`clear_unfinished`] at the package manager's
    /// next opening.
    fn commit(self: Box<Self>) -> Result<InstalledProgram, InstallError> {
        let StagedFolder {
            program_folder,
            program,
            unpacked,
            icons,
        } = *self;
        if !unpacked.path().is_dir() {
            let reason = "the app was removed while it was being installed";
            return Err(FolderError::unreadable_at(unpacked.path())(reason).into());
        }
        let replaced = installed_folder(&program_folder)?;
        let installed = unpacked.keep();
        let name = installed
            .file_name()
            .expect("a folder made in another has a name");
        let current = program_folder.join(CURRENT);
        write_whole(&current, name.as_encoded_bytes()).map_err(FolderError::io_at(&current))?;
        icons.forget(&program_folder);
        if let Some(replaced) = replaced
            && let Err(error) = remove(&replaced)
        {
            tracing::warn!(
                "the version replaced stays until the package manager opens again: {error}"
            );
        }
        Ok(program)
    }
}

/// Unpacks `program` into a folder of its own in `folder`, the folder of its id, as `unpack`
/// writes it: nothing installed changes, and the folder goes when the answer is dropped
/// uncommitted. Committed, it has `icons` let go of the version it replaces.
fn stage(
    folder: &Path,
    program: InstalledProgram,
    icons: &InstalledIcons,
    unpack: impl FnOnce(&Path) -> Result<(), InstallError>,
) -> Result<StagedFolder, InstallError> {
    fs::create_dir_all(folder).map_err(FolderError::io_at(folder))?;
    let unpacked = tempfile::Builder::new()
        .prefix(&format!("{}-", program.manifest.version()))
        .tempdir_in(folder)
        .map_err(FolderError::io_at(folder))?;
    unpack(unpacked.path())?;
    Ok(StagedFolder {
        program_folder: folder.to_owned(),
        program,
        unpacked,
        icons: icons.clone(),
    })
}

/// Unpacks `build` as its app's development install in `folder`, the folder of its development
/// id (`dev.example.notes.development`), an app of its own beside one installed under the plain
/// id: new, or in place of the development build installed before, whatever its version. No
/// package holds a development id, which `waos-package` refuses. Nothing installed changes.
fn stage_development(
    folder: &Path,
    build: &DevelopmentBuild,
    icons: &InstalledIcons,
) -> Result<StagedFolder, InstallError> {
    let manifest = DevelopmentBuild::installed_manifest(&build.manifest);
    let program = InstalledProgram {
        manifest: manifest.clone(),
        origin: Origin::Development {
            component_sha256: Sha256::digest(&build.component).into(),
        },
    };
    stage(folder, program, icons, |unpacked| {
        Ok(unpack_development(
            unpacked,
            &manifest,
            &build.component,
            build.icon.as_deref(),
        )?)
    })
}

/// Writes a development build into `folder`, as a package unpacks: `manifest`, `component`, the
/// icon where it has one, and the component's SHA-256, each on disk before the install goes on.
fn unpack_development(
    folder: &Path,
    manifest: &Manifest,
    component: &[u8],
    icon: Option<&[u8]>,
) -> Result<(), FolderError> {
    write_synced(&folder.join(MANIFEST), manifest.to_toml().as_bytes())?;
    if let Some(icon) = icon {
        write_synced(&folder.join(ICON), icon)?;
    }
    write_synced(&folder.join(COMPONENT), component)?;
    let sha256: [u8; 32] = Sha256::digest(component).into();
    write_synced(&folder.join(DEVELOPMENT_SHA256), &sha256)
}

/// The icon of the install unpacked in `folder`, its PNG's bytes; none for a development build
/// that had none.
fn read_icon(folder: &Path) -> Result<Option<Vec<u8>>, FolderError> {
    let path = folder.join(ICON);
    match fs::read(&path) {
        Ok(icon) => Ok(Some(icon)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FolderError::io_at(&path)(error)),
    }
}

/// Writes `contents` as the new file at `path`, on disk before it returns.
fn write_synced(path: &Path, contents: &[u8]) -> Result<(), FolderError> {
    let written = File::create(path).and_then(|mut file| {
        file.write_all(contents)?;
        file.sync_all()
    });
    written.map_err(FolderError::io_at(path))
}

/// Removes the program `id`, installed in `program`, its folder, with all the folder keeps:
/// moves the folder into `removing`, which removes the program, then removes it there.
fn take_out(program: &Path, id: &ProgramId, removing: &Path) -> Result<(), RemoveError> {
    if installed_folder(program)?.is_none() {
        return Err(RemoveError::NotInstalled(id.clone()));
    }
    fs::create_dir_all(removing).map_err(FolderError::io_at(removing))?;
    let moved = removing.join(id.as_str());
    remove_if_there(&moved)?;
    fs::rename(program, &moved).map_err(FolderError::io_at(program))?;
    Ok(remove(&moved)?)
}

/// Removes from `program`, a program's folder, all but what it keeps (`current`, the folder it
/// names, the program's settings and its own folders): the version an update replaced, and what
/// an install a crash interrupted left. A folder left keeping nothing goes too.
fn clear_unfinished(program: &Path) -> Result<(), FolderError> {
    let installed = installed_folder(program)?;
    let entries = fs::read_dir(program).map_err(FolderError::io_at(program))?;
    let mut kept = 0;
    for entry in entries {
        let path = entry.map_err(FolderError::io_at(program))?.path();
        if is_kept(&path, installed.as_deref()) {
            kept += 1;
        } else {
            remove(&path)?;
        }
    }
    if kept == 0 {
        fs::remove_dir(program).map_err(FolderError::io_at(program))?;
    }
    Ok(())
}

/// Whether `path`, in a program's folder, is kept: `current` and the folder it names, the
/// program's settings and its own folders.
fn is_kept(path: &Path, installed: Option<&Path>) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    Some(path) == installed
        || name.is_some_and(|name| name == CURRENT || KEPT_BY_OTHERS.contains(&name))
}

/// Removes whatever is at `path`, if anything is.
fn remove_if_there(path: &Path) -> Result<(), FolderError> {
    match fs::symlink_metadata(path) {
        Ok(_) => remove(path),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(FolderError::io_at(path)(error)),
    }
}

/// Removes the file or folder at `path`.
fn remove(path: &Path) -> Result<(), FolderError> {
    let removed = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    removed.map_err(FolderError::io_at(path))
}

/// Whether `name` is the name of one file or folder, not a path to another place.
fn is_one_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use waos_package::{Package, SigningKey, Version};

    use super::*;

    /// The start of a PNG of `side` by `side`, all an icon's check reads.
    fn png_header(side: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&side.to_be_bytes());
        png.extend_from_slice(&side.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        png
    }

    /// A package of `version` of `dev.example.triangle`, signed with `key`, written in `folder`.
    fn package(folder: &Path, version: &str, key: &SigningKey) -> Package {
        let manifest = Manifest::new(
            "dev.example.triangle".parse().unwrap(),
            "Triangle",
            version.parse().unwrap(),
        )
        .unwrap();
        let component = folder.join(format!("{version}.wasm"));
        fs::write(&component, format!("\0asm {version}")).unwrap();
        let icon = folder.join("icon.png");
        fs::write(&icon, png_header(256)).unwrap();
        let path = folder.join(format!("{version}.wapk"));
        waos_package::write(&path, &manifest, &component, &icon, key).unwrap();
        Package::open(&path).unwrap()
    }

    /// Installs `package` in `program`, as the package manager installs one.
    fn put_package(program: &Path, mut package: Package) {
        let installed = InstalledProgram {
            manifest: package.manifest().clone(),
            origin: Origin::Package {
                publisher: *package.publisher(),
            },
        };
        let icons = InstalledIcons::default();
        let unpack = |folder: &Path| Ok(package.unpack(folder)?);
        let staged = stage(program, installed, &icons, unpack).unwrap();
        Box::new(staged).commit().unwrap();
    }

    fn installed_version(program: &Path) -> Option<Version> {
        read_installed(program)
            .unwrap()
            .map(|installed| installed.manifest.version().clone())
    }

    /// The app's own folders in `program`, as app storage makes them at its first run.
    fn others_folders(program: &Path) -> (PathBuf, PathBuf) {
        let (data, cache) = (program.join("data"), program.join("cache"));
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&cache).unwrap();
        (data, cache)
    }

    fn entries(folder: &Path) -> usize {
        fs::read_dir(folder).unwrap().count()
    }

    /// Installs `package` in `store`, as the package manager installs one.
    fn install_in(store: &InstalledAppsFiles, mut package: Package) {
        store.stage(&mut package).unwrap().commit().unwrap();
    }

    #[test]
    fn an_installed_versions_icon_is_the_same_copy_each_time_it_is_asked_for() {
        let scratch = tempfile::tempdir().unwrap();
        let store = InstalledAppsFiles::open(&scratch.path().join("store")).unwrap();
        install_in(
            &store,
            package(scratch.path(), "1.0.0", &SigningKey::generate()),
        );
        let id = "dev.example.triangle".parse().unwrap();
        let (first, again) = (store.icon(&id).unwrap(), store.icon(&id).unwrap());
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(&*first, png_header(256).as_slice());
    }

    #[test]
    fn a_new_versions_icon_is_a_copy_of_its_own() {
        let scratch = tempfile::tempdir().unwrap();
        let store = InstalledAppsFiles::open(&scratch.path().join("store")).unwrap();
        let key = SigningKey::generate();
        install_in(&store, package(scratch.path(), "1.0.0", &key));
        let id = "dev.example.triangle".parse().unwrap();
        let earlier = store.icon(&id).unwrap();
        install_in(&store, package(scratch.path(), "1.1.0", &key));
        assert!(!Arc::ptr_eq(&earlier, &store.icon(&id).unwrap()));
    }

    #[test]
    fn an_install_is_the_folder_current_names() {
        let scratch = tempfile::tempdir().unwrap();
        let key = SigningKey::generate();
        let program = scratch.path().join("dev.example.triangle");
        put_package(&program, package(scratch.path(), "1.0.0", &key));
        let installed = read_installed(&program).unwrap().unwrap();
        assert_eq!(installed.manifest.version(), &Version::new(1, 0, 0));
        assert_eq!(installed.publisher(), Some(key.publisher()));
        let folder = installed_folder(&program).unwrap().unwrap();
        assert_eq!(fs::read(folder.join(COMPONENT)).unwrap(), b"\0asm 1.0.0");
        assert_eq!(entries(&program), 2);
    }

    #[test]
    fn an_update_removes_the_version_it_replaced() {
        let scratch = tempfile::tempdir().unwrap();
        let key = SigningKey::generate();
        let program = scratch.path().join("dev.example.triangle");
        put_package(&program, package(scratch.path(), "1.0.0", &key));
        let earlier = installed_folder(&program).unwrap().unwrap();
        put_package(&program, package(scratch.path(), "1.1.0", &key));
        assert_eq!(installed_version(&program), Some(Version::new(1, 1, 0)));
        assert!(!earlier.exists());
        assert_eq!(entries(&program), 2);
    }

    #[test]
    fn an_install_a_crash_interrupted_before_current_leaves_the_earlier_one() {
        let scratch = tempfile::tempdir().unwrap();
        let key = SigningKey::generate();
        let program = scratch.path().join("dev.example.triangle");
        put_package(&program, package(scratch.path(), "1.0.0", &key));
        let interrupted = program.join("1.1.0-interrupted");
        package(scratch.path(), "1.1.0", &key)
            .unpack(&interrupted)
            .unwrap();
        fs::write(program.join(".tmp-current"), "1.1.0-interrupted").unwrap();
        assert_eq!(installed_version(&program), Some(Version::new(1, 0, 0)));
        clear_unfinished(&program).unwrap();
        assert!(!interrupted.exists());
        assert_eq!(entries(&program), 2);
        assert_eq!(installed_version(&program), Some(Version::new(1, 0, 0)));
    }

    #[test]
    fn a_first_install_a_crash_interrupted_leaves_no_program() {
        let scratch = tempfile::tempdir().unwrap();
        let program = scratch.path().join("dev.example.triangle");
        package(scratch.path(), "1.0.0", &SigningKey::generate())
            .unpack(&program.join("1.0.0-interrupted"))
            .unwrap();
        assert_eq!(installed_version(&program), None);
        clear_unfinished(&program).unwrap();
        assert!(!program.exists());
    }

    #[test]
    fn a_program_run_in_development_keeps_its_folders_and_settings_uninstalled() {
        let scratch = tempfile::tempdir().unwrap();
        let program = scratch.path().join("dev.example.triangle");
        let (data, cache) = others_folders(&program);
        fs::write(data.join("notes.txt"), "kept").unwrap();
        fs::write(program.join("settings.toml"), "").unwrap();
        fs::create_dir(program.join("1.0.0-interrupted")).unwrap();
        clear_unfinished(&program).unwrap();
        assert_eq!(fs::read(data.join("notes.txt")).unwrap(), b"kept");
        assert!(cache.is_dir());
        assert_eq!(entries(&program), 3, "data, cache and settings");

        let key = SigningKey::generate();
        put_package(&program, package(scratch.path(), "1.0.0", &key));
        assert_eq!(entries(&program), 5, "its install beside them");
        assert_eq!(fs::read(data.join("notes.txt")).unwrap(), b"kept");
    }

    #[test]
    fn taking_a_program_out_removes_its_folder_with_all_it_keeps() {
        let scratch = tempfile::tempdir().unwrap();
        let program = scratch.path().join("dev.example.triangle");
        let removing = scratch.path().join("removing");
        let id: ProgramId = "dev.example.triangle".parse().unwrap();
        put_package(
            &program,
            package(scratch.path(), "1.0.0", &SigningKey::generate()),
        );
        others_folders(&program);
        take_out(&program, &id, &removing).unwrap();
        assert!(!program.exists());
        assert_eq!(entries(&removing), 0);
        assert!(matches!(
            take_out(&program, &id, &removing).unwrap_err(),
            RemoveError::NotInstalled(_)
        ));
    }

    #[test]
    fn a_program_run_only_in_development_is_not_taken_out() {
        let scratch = tempfile::tempdir().unwrap();
        let program = scratch.path().join("dev.example.triangle");
        let id: ProgramId = "dev.example.triangle".parse().unwrap();
        let (data, _) = others_folders(&program);
        let taken = take_out(&program, &id, &scratch.path().join("removing"));
        assert!(matches!(taken.unwrap_err(), RemoveError::NotInstalled(_)));
        assert!(data.is_dir());
    }

    #[test]
    fn a_current_that_names_another_place_is_unreadable() {
        let scratch = tempfile::tempdir().unwrap();
        let program = scratch.path().join("dev.example.triangle");
        fs::create_dir_all(&program).unwrap();
        for name in ["../elsewhere", "/elsewhere", "", "a/b"] {
            fs::write(program.join(CURRENT), name).unwrap();
            let error = installed_folder(&program).unwrap_err();
            assert!(
                matches!(error, FolderError::Unreadable { .. }),
                "{name}: {error}"
            );
        }
    }
}
