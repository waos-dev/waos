//! Installing in a test as WaOS installs, through the real package manager, without compiling a
//! component twice in a test run: the tests' package managers are handed [`TestCompiler`], which
//! compiles each component's content once, into a folder named by its SHA-256, and links that
//! code into each version's code folder. A compile is a function of the component's bytes and the
//! compiler alone, so the code is the code an install would compile; and a code file is never
//! changed in place, so a link to it is safe.
//!
//! A test that must see what happens while a compile runs ("Optimizing…", an install's
//! `Installing`) holds the compiler ([`HeldCompiler`]), so the compile waits for the test rather
//! than the test guessing with a timer how long it lasts.
//!
//! What a test means to compile during its run, its helpers compile beforehand
//! ([`TestCompiler::precompile`]): the first compile of a large program takes 20 s on a slow
//! machine, past the time a test waits for an answer, while a copy takes none of it.
//!
//! The invariant: a test that installs an app installs it through a package manager handed the
//! tests' compiler, a test's WaOS's (`startup::Setup::for_tests`) or one made here, so no test
//! waits on a compile another already did, and every test runs the package manager's real
//! checks and its one-step install.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use anyhow::Result;
use futures::StreamExt as _;
use sha2::{Digest, Sha256};
use waos_engine::Compiler;
use waos_headless::testing::{Hold, HoldGuard};
use waos_package::{Manifest, SigningKey};
use waos_services::packages::{
    AppInMemory, Caller, CodeCompiler, DevelopmentBuild, InstalledProgram, InstalledVersion,
    Origin, PackageContent, PackageManager,
};
use waos_services::permissions::NoPrompts;
use waos_services::sources::SourceProxy;

use crate::app_instances::stop_mailbox;
use crate::stores::Stores;
use crate::{Domains, open_domains};

/// The smallest component, as text, which the engine compiles as it does a binary: what a test
/// installs where it shows or removes a program but never runs it, since an install compiles, and
/// this compiles at once.
pub const EMPTY_COMPONENT: &[u8] = b"(component)";

/// The engine's compiler, compiling each component's content once in a test run.
pub struct TestCompiler(pub Compiler);

impl CodeCompiler for TestCompiler {
    fn compile(&self, component: &Path, code: &Path) -> Result<()> {
        let compiled = self.compiled(component)?;
        fs::create_dir_all(code)?;
        for file in fs::read_dir(&compiled)? {
            let file = file?.path();
            let name = file.file_name().expect("a file in a folder has a name");
            link_whole(&file, &code.join(name))?;
        }
        Ok(())
    }

    fn is_usable(&self, code: &Path) -> bool {
        self.0.is_compiled(code)
    }
}

/// Puts `file` at `linked`, linked or else copied beside it under a name of this writer's own, then
/// renamed into place: whoever maps the file `linked` named before keeps it whole, and another
/// test linking the same file at once replaces it whole too.
fn link_whole(file: &Path, linked: &Path) -> Result<()> {
    static WRITERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let writer = WRITERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = linked
        .file_name()
        .expect("a file has a name")
        .to_string_lossy();
    let partial = linked.with_file_name(format!(".{name}.{}.{writer}", std::process::id()));
    if fs::hard_link(file, &partial).is_err() {
        fs::copy(file, &partial)?;
    }
    fs::rename(&partial, linked)?;
    Ok(())
}

impl TestCompiler {
    /// Compiles the content of the component at `component` now, where the compiler holds none of
    /// its code: what a test's helper does before the test's install or launch compiles it, so
    /// the test's wait covers a copy, never a first compile. Content that does not compile is left
    /// for the install to refuse, as fast as it would be refused here.
    pub fn precompile(&self, component: &Path) {
        let _refused_at_the_install = self.compiled(component);
    }

    /// Whether the compiler holds the code of the content of the component at `component`.
    pub fn holds(&self, component: &Path) -> bool {
        fs::read(component).is_ok_and(|content| self.0.is_compiled(&shared_code(&content).1))
    }

    /// The folder of the code of the component at `component`, compiled there once per content.
    fn compiled(&self, component: &Path) -> Result<PathBuf> {
        let (sha256, code) = shared_code(&fs::read(component)?);
        let turn = turn_of(&sha256);
        let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.0.is_compiled(&code) {
            self.0.compile(component, &code)?;
        }
        Ok(code)
    }
}

/// The SHA-256 of `content`, in hex, and the folder the tests' compiler keeps its code in.
fn shared_code(content: &[u8]) -> (String, PathBuf) {
    let sha256 = hex::encode(Sha256::digest(content));
    let code = std::env::temp_dir().join("waos-test-code").join(&sha256);
    (sha256, code)
}

/// The turn of the content `sha256`: one compile of it at a time in this process.
fn turn_of(sha256: &str) -> Arc<Mutex<()>> {
    static TURNS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut turns = TURNS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Arc::clone(turns.entry(sha256.to_owned()).or_default())
}

/// The tests' compiler, whose compiles wait while a test holds it (`waos_headless::testing::Hold`).
#[derive(Default)]
pub struct HeldCompiler(Arc<Hold>);

impl HeldCompiler {
    /// Holds the compiler: a compile begun from now waits until the guard is dropped.
    pub fn hold(&self) -> HoldGuard {
        self.0.take()
    }
}

impl CodeCompiler for HeldCompiler {
    fn compile(&self, component: &Path, code: &Path) -> Result<()> {
        self.0.wait_for_release();
        test_compiler().compile(component, code)
    }

    fn is_usable(&self, code: &Path) -> bool {
        test_compiler().is_usable(code)
    }
}

/// The tests' compiler, set up as the tests' engines are, so they map its code.
pub fn test_compiler() -> TestCompiler {
    static COMPILER: OnceLock<Compiler> = OnceLock::new();
    let compiler = COMPILER.get_or_init(|| Compiler::new(false).expect("a compiler"));
    TestCompiler(compiler.clone())
}

/// A compiler for a test that never runs what it installs: it writes a marker in the code folder,
/// which is all it takes to be usable.
pub struct MarkerCompiler;

/// The file [`MarkerCompiler`] writes.
const MARKER: &str = "compiled";

impl CodeCompiler for MarkerCompiler {
    fn compile(&self, _component: &Path, code: &Path) -> Result<()> {
        fs::create_dir_all(code)?;
        fs::write(code.join(MARKER), b"")?;
        Ok(())
    }

    fn is_usable(&self, code: &Path) -> bool {
        code.join(MARKER).is_file()
    }
}

/// A test's domains, kept in memory, as WaOS opens them, for apps it never runs, with nobody to
/// ask: each app's own folders in `folder`, and the package manager's stops put in a mailbox
/// nobody reads, which answers each at once.
pub fn domains_never_run(folder: &Path) -> Domains {
    let stores = Stores::in_memory(Vec::new());
    let (stops, _nobody_reads) = stop_mailbox();
    let (compiler, prompts) = (Arc::new(MarkerCompiler), Arc::new(NoPrompts));
    open_domains(stores, folder, compiler, stops, SourceProxy::None, prompts)
        .expect("the domains open")
}

/// The test program at `component` as an app kept in memory, `id` named `name`, published with a
/// key of the test's own: its version the component and the code folder the build made, compiled
/// as an install leaves it, so it runs with nothing installed on disk and compiles at no launch.
pub fn built_app(component: &str, id: &str, name: &str) -> AppInMemory {
    let code = compiled_code_of(component);
    AppInMemory {
        version: Some(InstalledVersion::new(component.into(), code)),
        ..AppInMemory::new(published(id, name))
    }
}

/// The code folder the build made for the test program at `component`, compiled now by the tests'
/// compiler where it holds none of its code: an install compiles an app, so a test's launch never
/// waits on a compile, which takes seconds for a large program on a slow machine.
pub fn compiled_code_of(component: &str) -> PathBuf {
    let code = waos_test_programs::code_of(component);
    let compiler = test_compiler();
    if !compiler.is_usable(&code) {
        compiler
            .compile(Path::new(component), &code)
            .expect("a test program compiles");
    }
    code
}

/// An empty component, written in `folder`, whose content no test compiled before, in this run
/// or another: for a test of what the tests' compiler holds.
pub fn component_never_compiled(folder: &Path) -> PathBuf {
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock past 1970");
    let nonce = format!("{}-{}", std::process::id(), since_epoch.as_nanos());
    let component = folder.join(format!("never-compiled-{nonce}.wasm"));
    fs::create_dir_all(folder).unwrap();
    fs::write(&component, format!("(component) ;; {nonce}")).unwrap();
    component
}

/// The app `id`, named `name`, at 1.0.0, published with a key of the test's own.
fn published(id: &str, name: &str) -> InstalledProgram {
    let manifest = Manifest::new(id.parse().unwrap(), name, "1.0.0".parse().unwrap()).unwrap();
    InstalledProgram {
        manifest,
        origin: Origin::Package {
            publisher: SigningKey::generate().publisher(),
        },
    }
}

/// The app `id`, named `name`, kept in memory as a disk that lost its files leaves it: its
/// component, written in `folder`, is no component, and it has no code, so it neither loads nor
/// compiles.
pub fn spoiled_app(id: &str, name: &str, folder: &Path) -> AppInMemory {
    let component = folder.join(format!("{id}.wasm"));
    fs::write(&component, b"spoiled").unwrap();
    let code = folder.join("code").join(id);
    AppInMemory {
        version: Some(InstalledVersion::new(component, code)),
        ..AppInMemory::new(published(id, name))
    }
}

/// [`built_app`] as an update of WaOS that changed its engine leaves it: its code folder, in
/// `folder`, holds no code of this engine's, so its first open compiles it there.
pub fn built_app_not_compiled(component: &str, id: &str, name: &str, folder: &Path) -> AppInMemory {
    let app = built_app(component, id, name);
    let code = folder.join("code").join(id);
    AppInMemory {
        version: Some(InstalledVersion::new(component.into(), code)),
        ..app
    }
}

/// Installs the package at `file` with `packages`, for the user, and waits until it is installed,
/// on a thread and a runtime of its own, so a test on a runtime or off one calls it alike.
pub fn install_package(packages: &PackageManager, file: &Path) -> InstalledProgram {
    let bytes = fs::read(file).unwrap();
    let app = waos_package::Package::open(file)
        .expect("a package")
        .manifest()
        .id()
        .clone();
    let size = Some(bytes.len() as u64);
    let content = PackageContent::Package {
        app,
        bytes: futures::stream::iter([Ok(bytes)]).boxed(),
        size,
    };
    wait_installed(packages, content, Caller::User)
}

/// Installs the build of `manifest`, its component the test program at `component`, as its
/// development install, as `install_package` does.
pub fn install_development(
    packages: &PackageManager,
    manifest: Manifest,
    component: &str,
) -> InstalledProgram {
    let build = DevelopmentBuild {
        manifest,
        component: fs::read(component).unwrap(),
        icon: None,
    };
    wait_installed(
        packages,
        PackageContent::Development(build),
        Caller::DeveloperTools,
    )
}

/// What `content` comes to, installed for `caller`, waited for on a thread and a runtime of its
/// own.
fn wait_installed(
    packages: &PackageManager,
    content: PackageContent,
    caller: Caller,
) -> InstalledProgram {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async { packages.install(content, caller).finished().await })
            })
            .join()
            .unwrap()
    })
    .expect("the app installs")
}

/// The version of `id` installed now in `packages`, read under its lock, on a runtime of its own.
pub fn installed_version(packages: &PackageManager, id: &str) -> InstalledVersion {
    let id = id.parse().unwrap();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(async { packages.lock(&id).await.version() })
            })
            .join()
            .unwrap()
    })
    .expect("the app is installed")
}

/// Spoils `version`, installed, as a disk that lost its files would: its component and every code
/// file in its code folder, so the engine neither maps the code nor compiles it again.
pub fn spoil(version: &InstalledVersion) {
    fs::write(version.component(), b"spoiled").unwrap();
    for file in fs::read_dir(version.code()).unwrap() {
        let file = file.unwrap().path();
        // A link's file is shared with every test that compiled the same content: unlink first.
        fs::remove_file(&file).unwrap();
        fs::write(file, b"spoiled").unwrap();
    }
}
