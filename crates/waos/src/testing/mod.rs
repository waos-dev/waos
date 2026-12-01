//! What a test of WaOS, or of an app over it, starts WaOS with: the stand-ins for the slow
//! outside. A test's configuration (`Setup`) compiles with the tests' compiler, each component once
//! in a test run (`installs`) and reaches no network; it starts, then is handed a shell that makes
//! no windows (`engine`), or the test's own; and the packages it installs are written as a
//! publisher writes them (`packages`).

pub mod engine;
pub mod installs;
pub mod packages;

use std::path::Path;
use std::sync::Arc;

use crate::services::app_storage::AppStorage;
use crate::services::packages::{AppInMemory, InstalledAppsInMemory, InstalledAppsStore};
use waos_capabilities::{AuditLog as _, ProgramFolders};
use waos_engine::{AuditDay, CodeExecution, Compiler, Device, EngineTime, HttpProxy, Shell};
use waos_local::LocalCapabilities;
use waos_package::ProgramId;

use crate::services::permissions::{NoPrompts, Prompts};
use crate::services::sources::SourceProxy;

use crate::{Config, FreezePolicy, Stores, WaOS, WaOSHandle};
use engine::NoWindows;

/// What a test's WaOS starts with: its configuration and its stores.
pub struct Setup {
    pub config: Config,
    pub stores: Stores,
}

impl Setup {
    /// A test's WaOS over `stores`, the apps' own folders and their `/tmp` in `folder`: the tests'
    /// compiler, compiling each component once in a test run (`installs`), no proxy, the real
    /// time, this computer as the machine they may be given, and its tasks on
    /// `runtime`.
    pub fn for_tests(folder: &Path, stores: Stores, runtime: tokio::runtime::Handle) -> Setup {
        let config = Config {
            app_folders: folder.join("store"),
            temporary_folders: folder.join("tmp"),
            compiler: Compiler::new(
                CodeExecution::default(),
                waos_engine::PrebuiltCode::none(),
                false,
            )
            .expect("a compiler"),
            install_compiler: Arc::new(installs::test_compiler()),
            source_proxy: SourceProxy::None,
            first_sources: Vec::new(),
            built_in_apps: Vec::new(),
            http_proxy: HttpProxy::None,
            freeze: FreezePolicy::default(),
            time: EngineTime::Real,
            runtime,
            machines: vec![LocalCapabilities::new().machines()],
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

/// A test's WaOS started as `setup` says over `device`, with no shell yet: the test makes its
/// shell with the WaOS in hand, then sets it ([`WaOS::set_shell`]).
pub fn start(setup: Setup, device: Device) -> WaOS {
    WaOS::start(setup.config, setup.stores, device).expect("WaOS starts")
}

/// A test's WaOS started as `setup` says, with nobody to ask, its apps running with no windows
/// and no screens.
pub fn start_with_no_windows(setup: Setup) -> WaOS {
    start_with_no_windows_asking(setup, Arc::new(NoPrompts))
}

/// A test's WaOS started as `setup` says, its apps running with no windows and no screens, which
/// asks its user through `prompts`: the user as the test plays them.
pub fn start_with_no_windows_asking(setup: Setup, prompts: Arc<dyn Prompts>) -> WaOS {
    let waos = start(setup, Device::default());
    let shell = Shell {
        prompts: Box::new(prompts),
        ..engine::shell(Arc::new(NoWindows))
    };
    waos.set_shell(shell).expect("WaOS's one shell");
    waos
}

/// Stops every app running in `waos`, and resolves once each has ended.
pub async fn stop_every_app(waos: &WaOSHandle) {
    let services = waos.services().expect("WaOS runs");
    services.app_instances.stop_all().await;
}

/// Keeps `day` as what `app` did that day in `waos`' activity record, as if the app had done it.
pub fn keep_day(waos: &WaOSHandle, app: &ProgramId, day: &AuditDay) {
    let services = waos.services().expect("WaOS runs");
    services.audit_log.keep(app.as_str(), day);
}

/// The days `waos`' activity record keeps of what `app` did, as it kept them.
pub fn days_kept(waos: &WaOSHandle, app: &ProgramId) -> Vec<AuditDay> {
    let services = waos.services().expect("WaOS runs");
    services.audit_log.days(app.as_str())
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
pub fn apps_running(waos: &WaOSHandle) -> Vec<String> {
    (waos.apps().expect("WaOS runs").running().borrow().keys())
        .map(ToString::to_string)
        .collect()
}
