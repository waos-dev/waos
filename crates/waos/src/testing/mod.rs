//! What a test of WaOS, or of an app over it, starts WaOS with: the stand-ins for the slow
//! outside. A test's configuration (`Setup`) compiles with the tests' compiler, each component once
//! in a test run (`installs`), reaches no network and puts its apps' views in windows; its shell
//! makes no windows (`engine`), or is the test's own; and the packages it installs are written as a
//! publisher writes them (`packages`).

pub mod engine;
pub mod installs;
pub mod packages;

use std::path::Path;
use std::sync::Arc;

use waos_engine::{Compiler, EngineTime, FreezePolicy, HttpProxy, PlatformState, Shell};
use waos_local::LocalCapabilities;
use waos_services::packages::{AppInMemory, PackageManager};
use waos_services::permissions::{NoPrompts, Prompts};
use waos_services::sources::SourceProxy;

pub use crate::app_management::{AppManagementCall, AppManagementCalls};
use crate::{AppManagement, AppPlace, AppPlaces, Config, Stores, WaOS};
use engine::NoWindows;

/// What a test's WaOS starts with: its configuration and its stores.
pub struct Setup {
    pub config: Config,
    pub stores: Stores,
}

impl Setup {
    /// A test's WaOS over `stores`, the apps' own folders and their `/tmp` in `folder`: the tests'
    /// compiler, compiling each component once in a test run (`installs`), no proxy, the real
    /// time, its apps in windows, and its tasks on `runtime`.
    pub fn for_tests(folder: &Path, stores: Stores, runtime: tokio::runtime::Handle) -> Setup {
        let config = Config {
            app_folders: folder.join("store"),
            temporary_folders: folder.join("tmp"),
            compiler: Compiler::new(false).expect("a compiler"),
            install_compiler: Arc::new(installs::test_compiler()),
            source_proxy: SourceProxy::None,
            http_proxy: HttpProxy::None,
            freeze: FreezePolicy::default(),
            time: EngineTime::Real,
            places: AppPlaces::new(AppPlace::Windows),
            runtime,
        };
        Setup { config, stores }
    }

    /// A test's WaOS that keeps everything in memory, with `apps` installed, as
    /// [`Setup::for_tests`] sets it up in `folder`, its tasks on `runtime`.
    pub fn in_memory(
        folder: &Path,
        apps: Vec<AppInMemory>,
        runtime: tokio::runtime::Handle,
    ) -> Setup {
        Setup::for_tests(folder, Stores::in_memory(apps), runtime)
    }

    /// A test's WaOS that keeps everything in files in `folder`'s `store`, as
    /// [`Setup::for_tests`] sets it up there, its tasks on `runtime`.
    pub fn on_files(folder: &Path, runtime: tokio::runtime::Handle) -> Setup {
        let stores = Stores::files(&folder.join("store")).expect("the stores open");
        Setup::for_tests(folder, stores, runtime)
    }
}

/// A test's WaOS started as `setup` says, with nobody to ask, on the machine `platform` says, over
/// the shell `shell` makes from app management, its apps running with this computer's
/// capabilities.
pub fn start_asking_nobody(
    setup: Setup,
    platform: PlatformState,
    shell: impl FnOnce(&Arc<dyn AppManagement>) -> Shell,
) -> WaOS {
    start(setup, Arc::new(NoPrompts), platform, shell)
}

/// A test's WaOS started as `setup` says, with nobody to ask, its apps running with no windows
/// and no screens.
pub fn start_with_no_windows(setup: Setup) -> WaOS {
    start_with_no_windows_asking(setup, Arc::new(NoPrompts))
}

/// A test's WaOS started as `setup` says, its apps running with no windows and no screens, which
/// asks its user through `prompts`: the user as the test plays them.
pub fn start_with_no_windows_asking(setup: Setup, prompts: Arc<dyn Prompts>) -> WaOS {
    start(setup, prompts, engine::no_screens(), |_app_management| {
        engine::shell(Arc::new(NoWindows))
    })
}

/// A test's WaOS started as `setup` says, asking through `prompts`, on the machine `platform`
/// says, over the shell `shell` makes from app management, its apps running with this computer's
/// capabilities.
fn start(
    setup: Setup,
    prompts: Arc<dyn Prompts>,
    platform: PlatformState,
    shell: impl FnOnce(&Arc<dyn AppManagement>) -> Shell,
) -> WaOS {
    let capabilities = LocalCapabilities::new();
    let audio = capabilities.environment().audio;
    let (waos, ()) = WaOS::start(
        setup.config,
        setup.stores,
        prompts,
        platform,
        capabilities,
        audio,
        |app_management| Ok((shell(app_management), ())),
    )
    .expect("WaOS starts");
    waos
}

/// App management over `packages` for a test of a shell, and its other end, which the test reads
/// for the calls the shell makes.
pub fn app_management_mailbox(
    packages: Arc<PackageManager>,
) -> (Arc<dyn AppManagement>, AppManagementCalls) {
    let (mailbox, calls) = crate::app_management::mailbox(packages);
    (mailbox, calls)
}
