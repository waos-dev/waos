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

use crate::services::app_storage::AppStorage;
use crate::services::packages::{AppInMemory, InstalledAppsInMemory, InstalledAppsStore};
use waos_capabilities::{AuditLog as _, ProgramFolders};
use waos_engine::{AuditDay, Compiler, EngineTime, FreezePolicy, HttpProxy, PlatformState, Shell};
use waos_local::LocalCapabilities;
use waos_package::ProgramId;

pub use crate::services::packages::AppLock;
use crate::services::permissions::{NoPrompts, Prompts};
use crate::services::sources::SourceProxy;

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
            first_sources: Vec::new(),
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

/// App management for a test of a shell, over apps installed in memory that never run, their own
/// folders in `folder`, and its other end, which the test reads for the calls the shell makes.
pub fn app_management_mailbox(folder: &Path) -> (Arc<dyn AppManagement>, AppManagementCalls) {
    let packages = installs::domains_never_run(folder).packages;
    let (mailbox, calls) = crate::app_management::mailbox(packages);
    (mailbox, calls)
}

/// Stops every app running in `waos`, and resolves once each has ended.
pub async fn stop_every_app(waos: &WaOS) {
    waos.app_instances.stop_all().await;
}

/// Keeps `day` as what `app` did that day in `waos`' activity record, as if the app had done it.
pub fn keep_day(waos: &WaOS, app: &ProgramId, day: &AuditDay) {
    waos.activity.keep(app.as_str(), day);
}

/// The days `waos`' activity record keeps of what `app` did, as it kept them.
pub fn days_kept(waos: &WaOS, app: &ProgramId) -> Vec<AuditDay> {
    waos.activity.days(app.as_str())
}

/// The own folders of `app` in a WaOS whose apps' folders are in `app_folders`
/// (`Config::app_folders`), made where they are not yet, as its first run makes them.
pub fn app_folders(app_folders: &Path, app: &ProgramId) -> ProgramFolders {
    AppStorage::new(app_folders)
        .folders(app)
        .expect("the app's folders are made")
}

/// What is installed in a test's WaOS, kept in memory, with a hand to put an app among it behind
/// the package manager, as one installed before WaOS started is.
#[derive(Clone, Default)]
pub struct InstalledInMemory {
    apps: Arc<InstalledAppsInMemory>,
}

impl InstalledInMemory {
    /// Puts `app` among what is installed, in place of the one of its id.
    pub fn put(&self, app: AppInMemory) {
        self.apps.put(app);
    }

    /// Stores that keep everything in memory, what is installed among this.
    pub fn stores(&self) -> Stores {
        Stores {
            installed_apps: Arc::clone(&self.apps) as Arc<dyn InstalledAppsStore>,
            ..Stores::in_memory(Vec::new())
        }
    }
}

/// The ids of the apps running in `waos` now, as text, in no order.
pub fn apps_running(waos: &WaOS) -> Vec<String> {
    (waos.apps().running().borrow().keys())
        .map(ToString::to_string)
        .collect()
}

/// Waits for the lock of `app` in `waos`, which its installs, updates, removals and starts take:
/// the app stays as it is until the answer is dropped.
pub async fn lock(waos: &WaOS, app: &ProgramId) -> AppLock {
    waos.packages.lock(app).await
}
