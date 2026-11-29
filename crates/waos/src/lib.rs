//! WaOS, the whole, as Android's `SystemServer` starts the system: the services opened over the
//! stores it is handed, in the order each needs the others, each handed what it needs as it is
//! made; the engine started over the device it is handed, keeping its days in the activity
//! record; and the one owner of what runs, the app instances (`app_instances`). The mailbox the
//! package manager stops an app's instance through is made first, so neither end needs the other.
//! The shell comes after, as a desktop starts once the system runs: it is made with a handle of
//! WaOS in hand and registers ([`WaOS::set_shell`]); the engine places views with it and the
//! permissions ask the user through its prompts.
//!
//! Its host keeps the one [`WaOS`], and everyone else a [`WaOSHandle`]: the shell's parts, the
//! library, the dev server. A handle's calls come in groups, one per domain (`apps`, `packages`,
//! `sources`, `settings`, `activity`), each holding the services for that call and that domain's
//! calls: a rule that spans services lives in a call, and no service is handed out. The services'
//! words the calls use are the public modules [`packages`], [`permissions`] and [`sources`],
//! which hold types alone.
//!
//! What differs between one WaOS and another is passed in: where each service keeps what it owns
//! ([`Stores`]); where the apps' own folders are, where their views usually go, and how WaOS
//! compiles, reaches the network and keeps time ([`Config`]); the device; and the shell. Tests
//! pass the tests' compiler, their prompts and their shells (`testing`).
//!
//! WaOS ends in order ([`WaOS::shut_down`]): every call through a handle answers [`ShutDown`]
//! from then on; the app instances stop every app and wait for it; the task answering the
//! package manager's stops ends; every app's day is kept; and the services, the engine and the
//! shell are let go of.
//!
//! The invariant: nothing WaOS's services hold keeps WaOS: a part of the shell holds a handle,
//! which owns the services only while WaOS runs, so the ring a shell and its WaOS make ends at
//! the shut-down, or as the owner is dropped. Each service is made once, here, from the others
//! it needs, so none is handed another after it is made; the package manager is made before the
//! engine, so the compiler it is handed is made before the engine; and the app instances are made
//! last, from the package manager, Permissions and the engine.

mod app_instances;
mod environments;
mod held_starts;
mod inspected_apps;
mod launch_outputs;
mod places;
mod quitting;
#[cfg(test)]
mod roles_tests;
mod services;
mod shell_prompts;
#[cfg(test)]
mod shut_down_tests;
mod stores;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
mod waos_activity;
mod waos_apps;
mod waos_packages;
mod waos_settings;
mod waos_sources;

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use crate::services::activity::ActivityRecord;
use crate::services::app_storage::AppStorage;
use crate::services::packages::{CodeCompiler, InstalledApps, PackageManager};
use crate::services::permissions::Permissions;
use crate::services::sources::{Source, SourceProxy, Sources};
use anyhow::{Context as _, Result};
use waos_capabilities::Machines;
use waos_engine::{
    Compiler, Device, Engine, EngineConfig, EngineTime, FreezePolicy, HttpProxy, Shell,
};

pub use app_instances::{
    OpenConfiguration, OpenError, OpenPlace, OpenStage, Opened, OpenedFor, Opening,
    RunningInstances,
};
pub use launch_outputs::{Frames, LaunchOutput};
pub use places::{AppPlace, AppPlaces};
pub use stores::Stores;
pub use waos_activity::WaOSActivity;
pub use waos_apps::WaOSApps;
pub use waos_packages::WaOSPackages;
pub use waos_settings::WaOSSettings;
pub use waos_sources::WaOSSources;

use app_instances::{AppInstances, MailboxTask, StopMailbox, stop_mailbox};
use environments::AppEnvironments;

/// What is installed, in the words WaOS's calls about packages use.
pub mod packages {
    #[cfg(any(test, feature = "test-support"))]
    pub use crate::services::packages::AppInMemory;
    pub use crate::services::packages::{
        Caller, CodeCompiler, DevelopmentBuild, FolderError, InstallError, InstallProgress,
        InstallSessionInfo, InstalledProgram, InstalledVersion, Origin, RemoveError,
    };
}

/// What the user lets each app use, in the words WaOS's calls about settings use, and what asks
/// the user.
pub mod permissions {
    pub use crate::services::permissions::{
        Answer, AnswerFuture, AnswerWith, App, AppQuestion, AppSettings, AskedQuestion, Domain,
        DomainError, DomainRule, FileDialog, FileSystemGrant, GlobalSettings, Mount, NetworkGrant,
        NoPrompts, PerQuestion, Prompts, Question, Role, Setting, SettingsClosedFuture,
        SettingsError, SimulatedSound, Switch,
    };
}

/// Where apps come from, in the words WaOS's calls about sources use.
pub mod sources {
    pub use crate::services::sources::{Source, SourceError, SourceListError, SourceProxy, Url};
}

/// Where a WaOS keeps the apps' folders, where their views usually go, how it compiles, reaches
/// the network and keeps time, and the sources it comes with.
pub struct Config {
    /// The directory each app's own data and cache folders are made in, the first time it runs
    /// (`AppStorage`).
    pub app_folders: PathBuf,
    /// Where each running app's `/tmp` is made (`EngineConfig::temporary_folders`).
    pub temporary_folders: PathBuf,
    /// What compiles the apps' code, which the engine maps.
    pub compiler: Compiler,
    /// What the package manager compiles an install with: the engine's compiler
    /// ([`EngineCompiler`]), or the tests'.
    pub install_compiler: Arc<dyn CodeCompiler>,
    /// How the sources reach the network.
    pub source_proxy: SourceProxy,
    /// The sources WaOS comes with, the list the first time it starts; a list made already is
    /// kept as it is, so a source the user removed never comes back.
    pub first_sources: Vec<Source>,
    /// How the apps' HTTP reaches the network.
    pub http_proxy: HttpProxy,
    /// When an app out of sight is frozen.
    pub freeze: FreezePolicy,
    /// What moves the engine's time.
    pub time: EngineTime,
    /// Where each app's views go, the usual place among it, which the shell reads too.
    pub places: AppPlaces,
    /// Where WaOS's own tasks run: the app instances' answers to the package manager's stops, and
    /// their waits for each instance's end.
    pub runtime: tokio::runtime::Handle,
    /// The providers of the machines each app's user may pick for it, each of one kind.
    pub machines: Vec<Arc<dyn Machines>>,
}

/// WaOS, started: the one owner of its services, its engine and what runs, which its host (the
/// app's start, a test's fixture) keeps for as long as WaOS runs and shuts down at the end, as a
/// tokio `Runtime` is kept by whoever made it. Everyone else holds a [`WaOSHandle`]. Not `Clone`,
/// so only its host can shut it down; dropped, it lets go of everything as a shut-down does,
/// without waiting for the apps.
pub struct WaOS {
    inner: Arc<Inner>,
}

/// A reference to a WaOS, as a client holds it: cheap to clone, used from any thread, each call
/// going straight to the service on the caller's thread. It does not keep WaOS running: once its
/// host shuts WaOS down, each call answers [`ShutDown`], as a closed `sqlx::Pool` answers
/// `PoolClosed`. The shell's parts, the library, the deck and the dev server hold one.
#[derive(Clone)]
pub struct WaOSHandle {
    inner: Arc<Inner>,
}

/// What a WaOS and its handles share: its services while it runs, none once it has shut down.
struct Inner {
    services: RwLock<Option<Arc<Services>>>,
}

/// Why a call through a [`WaOSHandle`] did nothing: the WaOS it names has shut down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShutDown;

impl fmt::Display for ShutDown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WaOS has shut down")
    }
}

impl std::error::Error for ShutDown {}

/// WaOS's services, its engine and what runs, while it runs.
pub(crate) struct Services {
    /// The task answering the package manager's stops.
    stops: MailboxTask,
    app_instances: Arc<AppInstances>,
    packages: Arc<PackageManager>,
    permissions: Permissions,
    sources: Sources,
    /// Each app's own folders, which a test of an inspector reads.
    #[cfg(test)]
    storage: AppStorage,
    /// What each app did, which a test plants days in.
    #[cfg(any(test, feature = "test-support"))]
    activity: ActivityRecord,
    engine: Arc<Engine>,
    environments: Arc<AppEnvironments>,
    places: AppPlaces,
    /// Where WaOS's own tasks run, its shut-down among them.
    runtime: tokio::runtime::Handle,
}

impl WaOS {
    /// Starts WaOS as `config` says, as an operating system boots before its desktop: the
    /// services over `stores`, the engine over `device`, and the app instances. It has no shell
    /// until it is handed one ([`set_shell`](Self::set_shell)): until then an app runs as on a
    /// Linux with no desktop, and a question to the user is answered by nobody.
    pub fn start(config: Config, stores: Stores, device: Device) -> Result<WaOS> {
        let (stops, stop_requests) = stop_mailbox();
        let domains = open_domains(
            stores,
            &config.app_folders,
            config.install_compiler,
            stops,
            config.source_proxy,
        )?;
        if let Err(error) = domains.sources.start_with(&config.first_sources) {
            tracing::warn!("the sources WaOS comes with are not added: {error}");
        }
        let engine_config = EngineConfig {
            freeze: config.freeze,
            compiler: config.compiler,
            http_proxy: config.http_proxy,
            time: config.time,
            temporary_folders: config.temporary_folders,
            audit: Some(Arc::new(domains.activity.clone())),
        };
        let engine = Engine::new(engine_config, device).context("starting the engine")?;
        let engine = Arc::new(engine);
        let environments = AppEnvironments::new(
            config.machines,
            Arc::clone(&engine),
            domains.permissions.clone(),
            domains.storage.clone(),
        );
        let (app_instances, stops) = AppInstances::new(
            &domains,
            Arc::clone(&engine),
            Arc::clone(&environments),
            config.places.clone(),
            stop_requests,
            config.runtime.clone(),
        );
        #[cfg(test)]
        let storage = domains.storage.clone();
        #[cfg(any(test, feature = "test-support"))]
        let activity = domains.activity.clone();
        let Domains {
            packages,
            permissions,
            sources,
            ..
        } = domains;
        let services = Services {
            stops,
            app_instances,
            packages,
            permissions,
            sources,
            #[cfg(test)]
            storage,
            #[cfg(any(test, feature = "test-support"))]
            activity,
            engine,
            environments,
            places: config.places,
            runtime: config.runtime,
        };
        let inner = Inner {
            services: RwLock::new(Some(Arc::new(services))),
        };
        Ok(WaOS {
            inner: Arc::new(inner),
        })
    }

    /// A reference to this WaOS, for a client to hold.
    pub fn handle(&self) -> WaOSHandle {
        WaOSHandle {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Registers `shell` as WaOS's desktop, once, at its start with nothing open, as SystemUI
    /// registers with Android's system server: the engine places apps' views with it and the
    /// permissions ask the user through its prompts. The shell may hold this WaOS's handles; the
    /// shut-down lets go of it. An error where WaOS has a shell already.
    pub fn set_shell(&self, shell: Shell) -> Result<()> {
        let services = self.inner.services()?;
        let shell = Arc::new(shell);
        let prompts = shell_prompts::ShellPrompts(Arc::clone(&shell));
        services.permissions.ask_through(Arc::new(prompts))?;
        services.engine.set_shell(shell)
    }

    /// Ends WaOS in order, once awaited: from then on every call through a handle answers
    /// [`ShutDown`]; the app instances refuse every open and stop every app and wait for it; the
    /// task answering the package manager's stops ends; every app's day is kept; and WaOS lets go
    /// of its shell, its engine and its services, in the reverse of their start. Resolves once
    /// all that is done, on WaOS's own runtime whoever awaits it. As a quit agreed to, or a daemon
    /// ending, does before its process ends.
    pub fn shut_down(self) -> impl Future<Output = ()> + Send + 'static {
        let services = self.inner.take();
        async move {
            let Some(services) = services else {
                return;
            };
            let runtime = services.runtime.clone();
            let ending = runtime.spawn(async move {
                services.app_instances.shut_down().await;
                services.permissions.stop_asking();
                services.stops.end().await;
                let engine = Arc::clone(&services.engine);
                // Writes files.
                let kept = tokio::task::spawn_blocking(move || engine.keep_every_day());
                // A runtime shutting down has nobody left to keep days for.
                let _ = kept.await;
                drop(services);
            });
            // A runtime shutting down has ended the shut-down with everything else.
            let _ = ending.await;
        }
    }
}

/// What a test of WaOS's own reads of it while it runs.
#[cfg(test)]
impl WaOS {
    fn services(&self) -> Arc<Services> {
        self.inner.services().expect("WaOS runs")
    }
}

/// A WaOS dropped without its shut-down lets go of its services, its engine and its shell all the
/// same, so a forgotten shut-down keeps nothing alive; its apps end with the engine.
impl Drop for WaOS {
    fn drop(&mut self) {
        drop(self.inner.take());
    }
}

impl Inner {
    /// The services, for one call; [`ShutDown`] once WaOS has shut down.
    fn services(&self) -> Result<Arc<Services>, ShutDown> {
        let services = self.services.read().unwrap_or_else(PoisonError::into_inner);
        services.clone().ok_or(ShutDown)
    }

    /// The services, taken out, so every call from now on answers [`ShutDown`].
    fn take(&self) -> Option<Arc<Services>> {
        let mut services = self
            .services
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        services.take()
    }
}

/// The services, gone however they go, let go of the shell and of the task answering the
/// package manager's stops: the permissions' prompts, which the activity record's writer may hold
/// through the permissions a moment after the engine is gone, and the task, which holds the app
/// instances.
impl Drop for Services {
    fn drop(&mut self) {
        self.permissions.stop_asking();
        self.stops.cancel();
    }
}

impl WaOSHandle {
    /// What runs: opening an app, stopping one, and what runs and opens.
    pub fn apps(&self) -> Result<WaOSApps, ShutDown> {
        Ok(WaOSApps {
            waos: self.inner.services()?,
        })
    }

    /// What is installed, and every change of it.
    pub fn packages(&self) -> Result<WaOSPackages, ShutDown> {
        Ok(WaOSPackages {
            waos: self.inner.services()?,
        })
    }

    /// The sources the user added, and what each lists.
    pub fn sources(&self) -> Result<WaOSSources, ShutDown> {
        Ok(WaOSSources {
            waos: self.inner.services()?,
        })
    }

    /// What the user lets each app use, and the questions being asked.
    pub fn settings(&self) -> Result<WaOSSettings, ShutDown> {
        Ok(WaOSSettings {
            waos: self.inner.services()?,
        })
    }

    /// What each app did.
    pub fn activity(&self) -> Result<WaOSActivity, ShutDown> {
        Ok(WaOSActivity {
            waos: self.inner.services()?,
        })
    }

    /// Where each app's views go.
    pub fn places(&self) -> Result<AppPlaces, ShutDown> {
        Ok(self.inner.services()?.places.clone())
    }

    /// The system suspends WaOS, as a phone's does an app sent to the background: every app's day
    /// is kept, and every app is frozen at once. Resolves once the days are kept and the work the
    /// apps gave the GPU is done; at once where WaOS has shut down.
    pub fn suspend(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let services = self.inner.services().ok();
        let suspended = services.map(|services| {
            let gpu_work_done = services.engine.suspend();
            let engine = Arc::clone(&services.engine);
            // Writes files.
            let kept = services
                .runtime
                .spawn_blocking(move || engine.keep_every_day());
            (gpu_work_done, kept)
        });
        async move {
            if let Some((gpu_work_done, kept)) = suspended {
                gpu_work_done.await;
                // A runtime shutting down has nobody left to keep days for.
                let _ = kept.await;
            }
        }
    }

    /// The system resumes WaOS: every app frozen by [`suspend`](Self::suspend) runs again.
    pub fn resume(&self) {
        if let Ok(services) = self.inner.services() {
            services.engine.resume();
        }
    }

    /// WaOS's services, for one call; [`ShutDown`] once WaOS has shut down.
    pub(crate) fn services(&self) -> Result<Arc<Services>, ShutDown> {
        self.inner.services()
    }
}

/// What WaOS keeps of its apps over its stores, each with the service that owns it: what is
/// installed, what the user lets each app use, the sources, each app's own folders, and what each
/// app did.
pub(crate) struct Domains {
    pub(crate) packages: Arc<PackageManager>,
    pub(crate) permissions: Permissions,
    pub(crate) sources: Sources,
    pub(crate) storage: AppStorage,
    pub(crate) activity: ActivityRecord,
}

/// The services over `stores`, opened in the order each needs the other: the package manager,
/// compiling with `compiler` and stopping an app's instance through `stops`; Permissions, following
/// the package manager's record; the sources, read through
/// `proxy`; app storage, making the apps' own folders in `app_folders`; and the activity record,
/// recording as Permissions say, of the apps the package manager holds. The first steps of
/// [`WaOS::start`], which a test that never runs an app takes alone.
pub(crate) fn open_domains(
    stores: Stores,
    app_folders: &Path,
    compiler: Arc<dyn CodeCompiler>,
    stops: StopMailbox,
    proxy: SourceProxy,
) -> Result<Domains> {
    let packages = Arc::new(PackageManager::new(
        stores.installed_apps,
        compiler,
        Arc::new(stops),
    ));
    let permissions = Permissions::open(
        stores.settings,
        Arc::clone(&packages) as Arc<dyn InstalledApps>,
    );
    let sources = Sources::open(stores.sources, proxy).context("opening the sources")?;
    let activity = ActivityRecord::open(
        stores.activity,
        permissions.clone(),
        Arc::clone(&packages) as Arc<dyn InstalledApps>,
    )
    .context("opening the activity record")?;
    Ok(Domains {
        packages,
        permissions,
        sources,
        storage: AppStorage::new(app_folders),
        activity,
    })
}

/// The engine's compiler, as the package manager is handed it, since neither the engine nor the
/// package manager knows the other.
pub struct EngineCompiler(pub Compiler);

impl CodeCompiler for EngineCompiler {
    fn compile(&self, component: &Path, code: &Path) -> Result<()> {
        self.0.compile(component, code)
    }

    fn is_usable(&self, code: &Path) -> bool {
        self.0.is_compiled(code)
    }
}
