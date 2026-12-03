//! Installing in a test as WaOS installs, through the real package manager, without compiling a
//! component twice in a test run: the tests' package managers are handed [`TestCompiler`], which
//! compiles each component's content once, into a folder named by its SHA-256, and links that
//! code into each version's code folder; an app a test keeps in memory ([`built_app`]) has that
//! folder as its version's. A compile is a function of the component's bytes and the compiler
//! alone, so the code is the code an install would compile; and a code file is never changed in
//! place, so a link to it is safe.
//!
//! A test that must see what happens while a compile runs ("Optimizing…", an install's
//! `Installing`) holds the compiler ([`HeldCompiler`]), so the compile waits for the test rather
//! than the test guessing with a timer how long it lasts.
//!
//! A test program's SHA-256, which a development install records and its upload announces, is
//! taken once in a test run too ([`test_program_sha256`]): the debug builds are up to 120 MB, and
//! test after test installs the same ones.
//!
//! The invariants: a test that installs an app installs it through a package manager handed the
//! tests' compiler, a test's WaOS's (`startup::Setup::for_tests`) or one made here, so no test
//! waits on a compile another already did, and every test runs the package manager's real
//! checks and its one-step install. And nothing here writes in a test program's build code
//! folder (`waos_test_programs::code_of`), which the engine's own tests compile into: Windows
//! refuses to replace a file another test has mapped. A test that loads a test program loads it
//! from [`compiled_code_of`], since the engine only loads.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::services::packages::{
    AppInMemory, Caller, CodeCompiler, DevelopmentBuild, InstalledProgram, InstalledVersion,
    Origin, PackageContent,
};
use crate::services::permissions::AppSettings;
use crate::services::sources::SourceProxy;
use anyhow::Result;
use futures::StreamExt as _;
use sha2::{Digest, Sha256};
use waos_capabilities::ProgramGrants;
use waos_engine::{AddressSpace, CodeError, CodeExecution, Compiler, SignedCode};
use waos_headless::testing::{Hold, HoldGuard};
use waos_package::{Manifest, ProgramId, ProgramKind, SigningKey};

use crate::stores::Stores;
use crate::{Domains, EngineCompiler, WaOSHandle, open_domains};

/// The smallest component, as text, which the engine compiles as it does a binary: what a test
/// installs where it shows or removes a program but never runs it, since an install compiles, and
/// this compiles at once.
pub const EMPTY_COMPONENT: &[u8] = b"(component)";

/// The engine's compiler, compiling each component's content once in a test run.
pub struct TestCompiler(pub Compiler);

impl CodeCompiler for TestCompiler {
    fn compile(&self, component: &Path, code: &Path) -> Result<(), CodeError> {
        Ok(self.link_compiled(component, code)?)
    }

    fn is_compiled(&self, code: &Path) -> bool {
        self.0.is_compiled(code)
    }
}

impl TestCompiler {
    /// Links the code compiled once of `component`'s content into `code`.
    fn link_compiled(&self, component: &Path, code: &Path) -> Result<()> {
        let compiled = self.compiled(component, Sha256::digest(fs::read(component)?).into())?;
        fs::create_dir_all(code)?;
        for file in fs::read_dir(&compiled)? {
            let file = file?.path();
            let name = file.file_name().expect("a file in a folder has a name");
            link_whole(&file, &code.join(name))?;
        }
        Ok(())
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
    /// The folder of the code of the component at `component`, whose content's SHA-256 is
    /// `sha256`: compiled there once in this process, where nothing else writes in it.
    fn compiled(&self, component: &Path, sha256: [u8; 32]) -> Result<PathBuf> {
        let code = std::env::temp_dir()
            .join("waos-test-code")
            .join(hex::encode(sha256));
        compile_once(&EngineCompiler(self.0.clone()), component, &code)?;
        Ok(code)
    }
}

/// Values kept one per key for the whole process.
type PerKey<T> = OnceLock<Mutex<HashMap<String, Arc<T>>>>;

/// The value of `key` in `values`, made the first time `key` is asked for in this process.
fn value_of<T: Default>(values: &'static PerKey<T>, key: &str) -> Arc<T> {
    let mut values = values
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Arc::clone(values.entry(key.to_owned()).or_default())
}

/// The turn of the code folder `code`: one compile into it at a time in this process.
fn turn_of(code: &Path) -> Arc<Mutex<()>> {
    static TURNS: PerKey<Mutex<()>> = OnceLock::new();
    value_of(&TURNS, &code.to_string_lossy())
}

/// The SHA-256 of the test program at `component`, as a development install records it and its
/// upload announces it (`waos_dev_protocol::component_digest`), read and hashed once in this
/// process: a test program does not change while the tests run.
pub fn test_program_sha256(component: &Path) -> [u8; 32] {
    sha256_once(component, |component| {
        Sha256::digest(fs::read(component).expect("a test program")).into()
    })
}

/// The SHA-256 of `component` that `sha256` takes, taken once per component in this process:
/// whoever asks first takes it, and whoever asks meanwhile waits for it.
fn sha256_once(component: &Path, sha256: impl FnOnce(&Path) -> [u8; 32]) -> [u8; 32] {
    static SHA256S: PerKey<OnceLock<[u8; 32]>> = OnceLock::new();
    *value_of(&SHA256S, &component.to_string_lossy()).get_or_init(|| sha256(component))
}

/// The tests' compiler, whose compiles wait while a test holds it (`waos_headless::testing::Hold`),
/// and are counted.
#[derive(Default)]
pub struct HeldCompiler {
    hold: Arc<Hold>,
    compiles: AtomicUsize,
}

impl HeldCompiler {
    /// Holds the compiler: a compile begun from now waits until the guard is dropped.
    pub fn hold(&self) -> HoldGuard {
        self.hold.take()
    }

    /// How many compiles have begun.
    pub fn compiles(&self) -> usize {
        self.compiles.load(Ordering::SeqCst)
    }
}

impl CodeCompiler for HeldCompiler {
    fn compile(&self, component: &Path, code: &Path) -> Result<(), CodeError> {
        self.compiles.fetch_add(1, Ordering::SeqCst);
        self.hold.wait_for_release();
        test_compiler().compile(component, code)
    }

    fn is_compiled(&self, code: &Path) -> bool {
        test_compiler().is_compiled(code)
    }
}

/// The signed code of a system that runs native code only from a signed library and has no
/// certificate to sign one with, as an iPhone's WaOS before the user hands it theirs: every
/// library it is asked to write or open is refused for that.
pub struct WithoutCertificate;

impl SignedCode for WithoutCertificate {
    fn write(&self, _code: &[u8], _file: &Path) -> Result<(), CodeError> {
        Err(CodeError::NoCertificate)
    }

    fn open(&self, _file: &Path) -> Result<&'static [u8], CodeError> {
        Err(CodeError::NoCertificate)
    }
}

/// The engine's compiler where native code runs only from a signed library, and there is no
/// certificate to sign one with ([`WithoutCertificate`]).
pub fn compiler_without_certificate() -> Compiler {
    let execution = CodeExecution::Native {
        address_space: AddressSpace::Large,
        signed: Some(Arc::new(WithoutCertificate)),
    };
    Compiler::new(execution, false).expect("a compiler")
}

/// The tests' compiler, set up as the tests' engines are, so they map its code.
pub fn test_compiler() -> TestCompiler {
    static COMPILER: OnceLock<Compiler> = OnceLock::new();
    let compiler = COMPILER
        .get_or_init(|| Compiler::new(CodeExecution::default(), false).expect("a compiler"));
    TestCompiler(compiler.clone())
}

/// A compiler for a test that never runs what it installs: it writes a marker in the code folder,
/// which is all it takes to be usable.
pub struct MarkerCompiler;

/// The file [`MarkerCompiler`] writes.
const MARKER: &str = "compiled";

impl CodeCompiler for MarkerCompiler {
    fn compile(&self, _component: &Path, code: &Path) -> Result<(), CodeError> {
        let marked = fs::create_dir_all(code).and_then(|()| fs::write(code.join(MARKER), b""));
        Ok(marked.map_err(anyhow::Error::from)?)
    }

    fn is_compiled(&self, code: &Path) -> bool {
        code.join(MARKER).is_file()
    }
}

/// A test's domains, kept in memory, as WaOS opens them, for apps it never runs, with nobody to
/// ask: each app's own folders in `folder`.
pub(crate) fn domains_never_run(folder: &Path) -> Domains {
    let stores = Stores::in_memory(Vec::new());
    let compiler = Arc::new(MarkerCompiler);
    open_domains(stores, folder, compiler, SourceProxy::None).expect("the domains open")
}

/// What `app` may use, as WaOS hands it to its run: the real permissions, over settings kept in
/// memory with the app's own changed by `change`, asking nobody; its own folders made in `folder`,
/// as at its first run.
pub fn grants_of(
    folder: &Path,
    app: &ProgramId,
    change: impl FnOnce(&mut AppSettings),
) -> Arc<dyn ProgramGrants> {
    let domains = domains_never_run(folder);
    domains
        .storage
        .folders(app)
        .expect("its folders, as at its first run");
    (domains
        .permissions
        .change_app_settings(app, |_| false, change))
    .expect("settings in memory keep it");
    domains.permissions.of(app, app.as_str())
}

/// The test program at `component` as an app kept in memory, `id` named `name`, published with a
/// key of the test's own: its version the component and its content's code folder, compiled as
/// an install leaves it, so it runs with nothing installed on disk and compiles at no launch.
pub fn built_app(component: &str, id: &str, name: &str) -> AppInMemory {
    let code = compiled_code_of(component);
    AppInMemory {
        version: Some(InstalledVersion::new(component.into(), code)),
        ..AppInMemory::new(published(id, name))
    }
}

/// The test program at `component` as a tool kept in memory, as [`built_app`] makes an app, which
/// declares `commands`.
pub fn built_tool(component: &str, id: &str, name: &str, commands: &[&str]) -> AppInMemory {
    let mut tool = built_app(component, id, name);
    let commands = commands.iter().map(|&command| command.to_owned()).collect();
    tool.program.manifest = (tool.program.manifest)
        .with_kind(ProgramKind::Tool)
        .with_commands(commands)
        .expect("a test's commands are plain file names");
    tool
}

/// The code folder of the test program at `component`'s content, compiled by the tests' compiler
/// once in this process, the folder installs of it link from: an install compiles an app, so a
/// test's launch never waits on a compile, which takes seconds for a large program on a slow
/// machine.
pub fn compiled_code_of(component: &str) -> PathBuf {
    let component = Path::new(component);
    test_compiler()
        .compiled(component, test_program_sha256(component))
        .expect("a test program compiles")
}

/// Compiles the component at `component` into `code` with `compiler`, unless `code` holds usable
/// code already, one caller at a time per code folder in this process: whoever asks first
/// compiles, and whoever asks meanwhile waits for that compile and uses its code. Tests on several
/// threads share a content's code folder, and a second compile would replace files a test has
/// mapped, which Windows refuses.
fn compile_once(compiler: &dyn CodeCompiler, component: &Path, code: &Path) -> Result<()> {
    let turn = turn_of(code);
    let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
    if !compiler.is_compiled(code) {
        compiler.compile(component, code)?;
    }
    Ok(())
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

/// Installs the package at `file` in `waos`, for the user, and waits until it is installed, on a
/// thread and a runtime of its own, so a test on a runtime or off one calls it alike.
pub fn install_package(waos: &WaOSHandle, file: &Path) -> InstalledProgram {
    let bytes = fs::read(file).unwrap();
    let app = waos_package::Package::open(file)
        .expect("a package")
        .manifest()
        .id()
        .clone();
    let size = Some(bytes.len() as u64);
    let content = PackageContent::Package {
        app,
        name: None,
        icon: None,
        bytes: futures::stream::iter([Ok(bytes)]).boxed(),
        size,
    };
    wait_installed(waos, content, Caller::User)
}

/// Installs the build of `manifest`, its component the test program at `component`, as its
/// development install, as `install_package` does.
pub fn install_development(
    waos: &WaOSHandle,
    manifest: Manifest,
    component: &str,
) -> InstalledProgram {
    let build = DevelopmentBuild {
        manifest,
        component: fs::read(component).unwrap(),
        icon: None,
    };
    wait_installed(
        waos,
        PackageContent::Development(build),
        Caller::DeveloperTools,
    )
}

/// What `content` comes to, installed in `waos` for `caller` as its installs are, run and waited
/// for on a thread and a runtime of its own.
fn wait_installed(waos: &WaOSHandle, content: PackageContent, caller: Caller) -> InstalledProgram {
    let packages = waos.packages().expect("WaOS runs");
    let (session, installing) = packages.begin_install(content, caller);
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async {
                        installing.await;
                        session.finished().await
                    })
            })
            .join()
            .unwrap()
    })
    .expect("the app installs")
}

/// The version of `id` installed now in `waos`, read under its lock, on a runtime of its own.
pub fn installed_version(waos: &WaOSHandle, id: &str) -> InstalledVersion {
    let id = id.parse().unwrap();
    let services = waos.services().expect("WaOS runs");
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(async { services.packages.lock(&id).await.version() })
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

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, Condvar, Mutex, PoisonError};
    use std::thread;

    use anyhow::Result;

    use super::{CodeCompiler, CodeError, MarkerCompiler, compile_once, sha256_once};

    /// How many threads ask for one component's code at once.
    const ASKERS: usize = 8;

    /// The marker compiler, counting its compiles, each of which waits until every asker has
    /// asked: an asker that compiled too would have done so by then.
    #[derive(Default)]
    struct CountingCompiler {
        compiles: AtomicUsize,
        asked: Mutex<usize>,
        all_asked: Condvar,
    }

    impl CountingCompiler {
        fn ask(&self) {
            *self.asked.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            self.all_asked.notify_all();
        }
    }

    impl CodeCompiler for CountingCompiler {
        fn compile(&self, component: &Path, code: &Path) -> Result<(), CodeError> {
            let asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
            drop(
                self.all_asked
                    .wait_while(asked, |asked| *asked < ASKERS)
                    .unwrap_or_else(PoisonError::into_inner),
            );
            self.compiles.fetch_add(1, Ordering::SeqCst);
            MarkerCompiler.compile(component, code)
        }

        fn is_compiled(&self, code: &Path) -> bool {
            MarkerCompiler.is_compiled(code)
        }
    }

    #[test]
    fn many_threads_asking_for_one_components_code_at_once_compile_it_once() {
        let folder = tempfile::tempdir().unwrap();
        let code = folder.path().join("code");
        let compiler = Arc::new(CountingCompiler::default());
        let start = Arc::new(Barrier::new(ASKERS));
        let askers: Vec<_> = (0..ASKERS)
            .map(|_| {
                let (compiler, start, code) =
                    (Arc::clone(&compiler), Arc::clone(&start), code.clone());
                thread::spawn(move || {
                    start.wait();
                    compiler.ask();
                    compile_once(&*compiler, Path::new("app.wasm"), &code).unwrap();
                })
            })
            .collect();
        for asker in askers {
            asker.join().unwrap();
        }
        assert_eq!(compiler.compiles.load(Ordering::SeqCst), 1);
        assert!(compiler.is_compiled(&code));
    }

    #[test]
    fn many_threads_asking_for_one_components_sha256_at_once_hash_it_once() {
        let folder = tempfile::tempdir().unwrap();
        let component = folder.path().join("app.wasm");
        let hashes = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(ASKERS));
        let askers: Vec<_> = (0..ASKERS)
            .map(|_| {
                let (hashes, start, component) =
                    (Arc::clone(&hashes), Arc::clone(&start), component.clone());
                thread::spawn(move || {
                    start.wait();
                    sha256_once(&component, |_| {
                        hashes.fetch_add(1, Ordering::SeqCst);
                        [7; 32]
                    })
                })
            })
            .collect();
        for asker in askers {
            assert_eq!(asker.join().unwrap(), [7; 32]);
        }
        assert_eq!(hashes.load(Ordering::SeqCst), 1);
    }
}
