//! What the package manager's tests install with: the real manager over a throwaway folder, or over
//! the installed apps kept in memory, with instant stand-ins for what it is handed (a compiler that writes a marker file, and a way to
//! stop apps that records each stop), and signed packages written to a folder.

#![allow(dead_code, reason = "each test crate uses its own part of the support")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::built_in_apps::BuiltInApp;
use crate::services::packages::{
    ByteStream, Caller, CodeCompiler, DevelopmentBuild, InstallError, InstalledAppsFiles,
    InstalledAppsInMemory, InstalledProgram, PackageContent, PackageManager, RemoveError,
};
use crate::services::tests::support::install_now;
use futures::channel::mpsc;
use futures::stream::{self, StreamExt as _};
use tempfile::TempDir;
use waos_package::{Manifest, ProgramId, SigningKey};

pub const TRIANGLE: &str = "dev.example.triangle";

pub fn triangle() -> ProgramId {
    TRIANGLE.parse().unwrap()
}

/// The file the stand-in compiler writes in a code folder, holding the component it compiled.
pub const MARKER: &str = "compiled";

/// What a component says to make the stand-in compiler refuse it.
pub const UNCOMPILABLE: &[u8] = b"\0asm does not compile";

/// A compiler that copies the component into a marker file, refusing [`UNCOMPILABLE`], and counts
/// its compiles.
#[derive(Default)]
pub struct MarkerCompiler {
    pub compiles: Mutex<usize>,
}

impl CodeCompiler for MarkerCompiler {
    fn compile(&self, component: &Path, code: &Path) -> anyhow::Result<()> {
        *self.compiles.lock().unwrap() += 1;
        let bytes = fs::read(component)?;
        anyhow::ensure!(bytes != UNCOMPILABLE, "the stand-in refuses it");
        fs::create_dir_all(code)?;
        fs::write(code.join(MARKER), bytes)?;
        Ok(())
    }

    fn is_compiled(&self, _component: &Path, code: &Path) -> bool {
        code.join(MARKER).is_file()
    }
}

/// A package manager over a throwaway folder, or over memory, with what it was handed.
pub struct Manager {
    pub packages: PackageManager,
    pub compiler: Arc<MarkerCompiler>,
    /// The folder the installed apps are kept in, for a manager over a folder.
    pub folder: PathBuf,
    /// Where the packages it installs are written first.
    pub scratch: TempDir,
}

impl Manager {
    pub fn new() -> Manager {
        Manager::carrying(&[])
    }

    /// A package manager over a throwaway folder, the running WaOS carrying `built_in`.
    pub fn carrying(built_in: &[&str]) -> Manager {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("store");
        let compiler = Arc::new(MarkerCompiler::default());
        let packages = open(&folder, &compiler, ids(built_in));
        Manager {
            packages,
            compiler,
            folder,
            scratch,
        }
    }

    /// A package manager over the installed apps kept in memory, nothing installed.
    pub fn in_memory() -> Manager {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("store");
        let compiler = Arc::new(MarkerCompiler::default());
        let packages = PackageManager::new(
            Arc::new(InstalledAppsInMemory::default()),
            Arc::clone(&compiler) as Arc<dyn CodeCompiler>,
            BTreeSet::new(),
        );
        Manager {
            packages,
            compiler,
            folder,
            scratch,
        }
    }

    /// The package manager opened again over the same folder, as after a restart, the running
    /// WaOS carrying `built_in`.
    pub fn reopened_carrying(&self, built_in: &[&str]) -> PackageManager {
        open(&self.folder, &self.compiler, ids(built_in))
    }

    /// The package manager opened again over the same folder, as after a restart.
    pub fn reopened(&self) -> PackageManager {
        self.reopened_carrying(&[])
    }

    /// The triangle at `version`, signed with `key`, as a package's bytes.
    pub fn package(&self, version: &str, key: &SigningKey) -> Vec<u8> {
        package_bytes(self.scratch.path(), TRIANGLE, version, key)
    }

    /// Installs `bytes`, a package of the triangle, for the user, and waits for the answer.
    pub async fn install(&self, bytes: Vec<u8>) -> Result<InstalledProgram, InstallError> {
        install_now(&self.packages, content(TRIANGLE, bytes), Caller::User).await
    }

    /// Installs `bytes`, a package of the triangle, as WaOS installs one it carries, and waits
    /// for the answer: none where that version was installed already.
    pub async fn install_built_in(
        &self,
        bytes: Vec<u8>,
    ) -> Result<Option<InstalledProgram>, InstallError> {
        let package = self.scratch.path().join("carried.wapk");
        std::fs::write(&package, bytes).unwrap();
        let carried = BuiltInApp {
            id: triangle(),
            package,
        };
        let installed = self.packages.install_built_in(carried).await?;
        Ok(installed.map(|installed| installed.program))
    }

    /// Removes the app `id`, with nothing of another owner's to forget: the removal begun, then
    /// committed at once.
    pub async fn remove(&self, id: &ProgramId) -> Result<(), RemoveError> {
        self.packages.begin_removal(id).await?.commit().await
    }

    /// The versions installed, by id.
    pub fn installed(&self) -> Vec<(String, String)> {
        self.packages
            .installed()
            .into_iter()
            .map(|program| {
                let manifest = program.manifest;
                (manifest.id().to_string(), manifest.version().to_string())
            })
            .collect()
    }

    /// The folder of the app `id`, in the package manager's.
    pub fn program_folder(&self, id: &ProgramId) -> PathBuf {
        self.folder.join("packages/installed").join(id.as_str())
    }
}

fn open(
    folder: &Path,
    compiler: &Arc<MarkerCompiler>,
    built_in: BTreeSet<ProgramId>,
) -> PackageManager {
    PackageManager::new(
        Arc::new(InstalledAppsFiles::open(folder).unwrap()),
        Arc::clone(compiler) as Arc<dyn CodeCompiler>,
        built_in,
    )
}

fn ids(apps: &[&str]) -> BTreeSet<ProgramId> {
    apps.iter().map(|id| id.parse().unwrap()).collect()
}

pub fn triangle_at(version: &str) -> Vec<(String, String)> {
    vec![(TRIANGLE.to_owned(), version.to_owned())]
}

/// A package of `app`, its bytes sent whole.
pub fn content(app: &str, bytes: Vec<u8>) -> PackageContent {
    let size = Some(bytes.len() as u64);
    PackageContent::Package {
        app: app.parse().unwrap(),
        name: None,
        icon: None,
        bytes: stream::iter([Ok(bytes)]).boxed(),
        size,
    }
}

/// A package of the triangle whose bytes are sent through the answer's sender, as a download
/// sends them, ending when the sender is dropped.
pub fn sent(
    size: Option<u64>,
) -> (
    PackageContent,
    mpsc::UnboundedSender<std::io::Result<Vec<u8>>>,
) {
    let (sender, receiver) = mpsc::unbounded();
    let bytes: ByteStream = receiver.boxed();
    let content = PackageContent::Package {
        app: triangle(),
        name: None,
        icon: None,
        bytes,
        size,
    };
    (content, sender)
}

/// The triangle's development build at `version`, its component `component`, with no icon.
pub fn build(version: &str, component: &[u8]) -> DevelopmentBuild {
    DevelopmentBuild {
        manifest: Manifest::new(triangle(), "Triangle", version.parse().unwrap()).unwrap(),
        component: component.to_vec(),
        icon: None,
    }
}

/// The component of `id` at `version`: bytes that say which they are.
pub fn component_of(id: &str, version: &str) -> Vec<u8> {
    format!("\0asm {id} {version}").into_bytes()
}

/// The bytes of a package of `id` at `version`, signed with `key`, written in `folder` first.
pub fn package_bytes(folder: &Path, id: &str, version: &str, key: &SigningKey) -> Vec<u8> {
    fs::read(write_package(folder, id, version, key)).unwrap()
}

/// A package of `id` at `version`, signed with `key`, written in `folder` as
/// `<id>-<version>.wapk`.
pub fn write_package(folder: &Path, id: &str, version: &str, key: &SigningKey) -> PathBuf {
    let manifest =
        Manifest::new(id.parse().unwrap(), "Triangle", version.parse().unwrap()).unwrap();
    let component = folder.join(format!("{id}-{version}.wasm"));
    fs::write(&component, component_of(id, version)).unwrap();
    let icon = folder.join("icon.png");
    fs::write(&icon, png_header(256)).unwrap();
    let path = folder.join(format!("{id}-{version}.wapk"));
    waos_package::write(&path, &manifest, &component, &icon, key).unwrap();
    path
}

/// The start of a PNG of `side` by `side`, all an icon's check reads.
fn png_header(side: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    png.extend_from_slice(&side.to_be_bytes());
    png.extend_from_slice(&side.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    png
}
