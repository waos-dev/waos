//! WaOS, the whole, as Android's `SystemServer` starts the system: the services opened over the
//! stores it is handed, in the order each needs the others, each handed what it needs as it is
//! made; the engine started over the device it is handed, keeping its days through WaOS's audit
//! log (`waos_activity`), in the activity record of the apps recorded; and the one owner of what
//! runs, the app instances (`app_instances`), over the engine. The shell comes after, as a desktop starts once the system runs: it is made with a handle of
//! WaOS in hand and registers ([`WaOS::set_shell`]); the engine places views with it and the
//! permissions ask the user through its prompts.
//!
//! Its host keeps the one [`WaOS`], and everyone else a [`WaOSHandle`]: the shell's parts, the
//! library, the dev server. A handle's calls come in groups, one per domain (`apps`, `packages`,
//! `sources`, `settings`, `activity`), each holding the services for that call and that domain's
//! calls: a rule that spans services lives in a call, which asks each in order, and no service
//! is handed out. No service calls another: each is made over its own store, so dependencies go
//! one way, from WaOS's calls down to the services and the engine. The services'
//! words the calls use are the public modules [`packages`], [`permissions`] and [`sources`],
//! which hold types alone.
//!
//! What differs between one WaOS and another is passed in: where each service keeps what it owns
//! ([`Stores`]); where the apps' own folders are, and how WaOS compiles, reaches the network and
//! keeps time ([`Config`]); the device; and the shell. Tests pass the tests' compiler, their
//! prompts and their shells (`testing`).
//!
//! WaOS ends in order ([`WaOS::shut_down`]): every call through a handle answers [`ShutDown`]
//! from then on; the app instances stop every app and wait for it; every app's day is kept; and
//! the services, the engine and the shell are let go of.
//!
//! The invariant: nothing WaOS's services hold keeps WaOS: a part of the shell holds a handle,
//! which owns the services only while WaOS runs, so the ring a shell and its WaOS make ends at
//! the shut-down, or as the owner is dropped. Each service is made once, here, over its own store
//! and handed no other service; the package manager is made before the engine, so the compiler
//! it is handed is made before the engine; WaOS's audit log is made over the services it reads
//! before the engine, which keeps its days through it; and the app instances are made last, over
//! the engine.

mod app_instances;
pub mod built_in_apps;
mod environments;
mod inspected_apps;
mod launch_outputs;
mod opens;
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

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use tokio::sync::watch;

use crate::built_in_apps::BuiltInApp;
use crate::services::activity::ActivityRecord;
use crate::services::app_storage::AppStorage;
use crate::services::packages::{CodeCompiler, PackageManager};
use crate::services::permissions::Permissions;
use crate::services::sources::{Source, SourceProxy, Sources};
use anyhow::{Context as _, Result};
use waos_capabilities::Machines;
use waos_engine::{Compiler, Device, Engine, EngineConfig, EngineTime, HttpProxy, Shell};
use waos_package::ProgramId;

pub use app_instances::{
    FreezePolicy, OpenConfiguration, OpenError, Opened, OpenedFor, RunningInstances,
};
pub use launch_outputs::{Frames, LaunchOutput};
pub use opens::{OpenStage, Opening};
pub use stores::Stores;
pub use waos_activity::WaOSActivity;
pub use waos_apps::WaOSApps;
pub use waos_packages::WaOSPackages;
pub use waos_settings::WaOSSettings;
pub use waos_sources::WaOSSources;

use app_instances::AppInstances;
use environments::AppEnvironments;
use opens::Opens;
use waos_activity::WaOSAuditLog;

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
        Answer, AnswerFuture, AnswerWith, AppInfo, AppQuestion, AppSettings, AskedQuestion, Domain,
        DomainError, DomainRule, FileDialog, FileSystemGrant, GlobalSettings, Mount, NetworkGrant,
        NoPrompts, PerQuestion, Prompts, Question, Role, Setting, SettingsClosedFuture,
        SettingsError, SimulatedSound, Switch,
    };
}

/// Where apps come from, in the words WaOS's calls about sources use.
pub mod sources {
    pub use crate::services::sources::{Source, SourceError, SourceListError, SourceProxy, Url};
}

/// Where a WaOS keeps the apps' folders, how it compiles, reaches the network and keeps time, and
/// the sources it comes with.
pub struct Config {
    /// The directory app storage keeps each app's own data and cache folders in, in a folder of
    /// its own, made the first time the app runs (`AppStorage`).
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
    /// The apps built into WaOS, which it carries: each is installed as it starts, where that
    /// version is not installed already, and is built in while WaOS carries it
    /// (`PackageManager::install_built_in`).
    pub built_in_apps: Vec<BuiltInApp>,
    /// How the apps' HTTP reaches the network.
    pub http_proxy: HttpProxy,
    /// When the app instances freeze an app out of sight.
    pub freeze: FreezePolicy,
    /// What moves the engine's time.
    pub time: EngineTime,
    /// Where WaOS's own tasks run: the opens, the installs and the app instances' waits for each
    /// instance's end.
    pub runtime: tokio::runtime::Handle,
    /// The providers of the machines each app's user may pick for it, each of one kind.
    pub machines: Vec<Arc<dyn Machines>>,
}

/// WaOS, started: the one owner of its services, its engine and what runs, which its host (the
/// app's singleton, a test's fixture) keeps for as long as its process or the test runs, and shuts
/// down at the end, as a tokio `Runtime` is kept by whoever made it. Everyone else holds a
/// [`WaOSHandle`]. Not `Clone`, so only its host can shut it down; dropped, it lets go of
/// everything as a shut-down does, without waiting for the apps.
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

/// What a WaOS and its handles share: its services while it runs, none once it has shut down; and
/// whether it has ended, which every shut-down waits for.
struct Inner {
    services: RwLock<Option<Arc<Services>>>,
    ended: watch::Sender<bool>,
}

/// Tells every shut-down of a WaOS that it has ended, once dropped: as the shut-down's work ends,
/// however it ends.
struct EndNotice(Arc<Inner>);

impl Drop for EndNotice {
    fn drop(&mut self) {
        self.0.ended.send_replace(true);
    }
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
    app_instances: Arc<AppInstances>,
    /// The opens under way, each with its stage.
    opens: Arc<Opens>,
    packages: Arc<PackageManager>,
    permissions: Permissions,
    sources: Sources,
    /// Each app's own folders, which a removal forgets.
    storage: AppStorage,
    /// What each app did, which a removal forgets.
    activity: ActivityRecord,
    /// The engine's audit log, which keeps an app's days only while it is recorded.
    audit_log: Arc<WaOSAuditLog>,
    engine: Arc<Engine>,
    environments: Arc<AppEnvironments>,
    /// Where WaOS's own tasks run, its shut-down among them.
    runtime: tokio::runtime::Handle,
}

impl WaOS {
    /// Starts WaOS as `config` says, as an operating system boots before its desktop: the
    /// services over `stores`, the engine over `device`, and the app instances. It has no shell
    /// until it is handed one ([`set_shell`](Self::set_shell)): until then an app runs as on a
    /// Linux with no desktop, and a question to the user is answered by nobody.
    pub fn start(config: Config, stores: Stores, device: Device) -> Result<WaOS> {
        let built_in = (config.built_in_apps.iter())
            .map(|app| app.id.clone())
            .collect();
        let domains = open_domains(
            stores,
            &config.app_folders,
            config.install_compiler,
            built_in,
            config.source_proxy,
        )?;
        if let Err(error) = domains.sources.start_with(&config.first_sources) {
            tracing::warn!("the sources WaOS comes with are not added: {error}");
        }
        install_built_in_apps(&domains.packages, config.built_in_apps, &config.runtime);
        let audit_log = Arc::new(WaOSAuditLog::new(
            domains.activity.clone(),
            Arc::clone(&domains.packages),
            domains.permissions.clone(),
        ));
        audit_log.forget_unrecorded();
        let engine_config = EngineConfig {
            compiler: config.compiler,
            http_proxy: config.http_proxy,
            time: config.time,
            temporary_folders: config.temporary_folders,
            audit: Some(Arc::clone(&audit_log) as Arc<dyn waos_capabilities::AuditLog>),
        };
        let engine = Engine::new(engine_config, device).context("starting the engine")?;
        let engine = Arc::new(engine);
        let environments = AppEnvironments::new(
            config.machines,
            Arc::clone(&engine),
            domains.permissions.clone(),
            domains.storage.clone(),
        );
        let app_instances = Arc::new(AppInstances::new(
            Arc::clone(&engine),
            config.freeze,
            config.runtime.clone(),
        ));
        let Domains {
            packages,
            permissions,
            sources,
            storage,
            activity,
        } = domains;
        let services = Services {
            app_instances,
            opens: Arc::new(Opens::new(watch::Sender::default())),
            packages,
            permissions,
            sources,
            storage,
            activity,
            audit_log,
            engine,
            environments,
            runtime: config.runtime,
        };
        let inner = Inner {
            services: RwLock::new(Some(Arc::new(services))),
            ended: watch::Sender::new(false),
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
        services.permissions.set_prompts(Arc::new(prompts))?;
        services.engine.set_shell(shell)
    }

    /// Ends WaOS in order, from the call, on WaOS's own runtime: from then on every call through
    /// a handle answers [`ShutDown`]; the app instances refuse every open and stop every app and
    /// wait for it; every app's day is kept; and WaOS lets go of its shell, its engine and its
    /// services, in the reverse of their start. Resolves once all that is done, whoever awaits it.
    /// Called again, it finds nothing to end, and resolves once the first call's end is done, as
    /// sqlx's `Pool::close` does. As a quit agreed to, or a daemon ending, does before its process
    /// ends.
    pub fn shut_down(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let mut ended = self.inner.ended.subscribe();
        if let Some(services) = self.inner.take() {
            let notice = EndNotice(Arc::clone(&self.inner));
            services.runtime.clone().spawn(async move {
                services.app_instances.shut_down().await;
                services.permissions.clear_prompts();
                let engine = Arc::clone(&services.engine);
                // Writes files.
                let kept = tokio::task::spawn_blocking(move || engine.keep_every_day());
                // A runtime shutting down has nobody left to keep days for.
                let _ = kept.await;
                drop(services);
                drop(notice);
            });
        }
        async move {
            // A WaOS gone has nothing left to end.
            let _ = ended.wait_for(|ended| *ended).await;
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
        if let Some(services) = self.inner.take() {
            drop(services);
            self.inner.ended.send_replace(true);
        }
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

/// The services, gone however they go, let go of the shell: the permissions' prompts, which the
/// engine's audit log may hold through the permissions a moment after the engine is gone.
impl Drop for Services {
    fn drop(&mut self) {
        self.permissions.clear_prompts();
    }
}

impl WaOSHandle {
    /// What runs: opening an app, stopping one, and what runs and opens.
    pub fn apps(&self) -> Result<WaOSApps, ShutDown> {
        Ok(WaOSApps {
            waos: self.inner.services()?,
            handle: self.clone(),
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

    /// The system suspends WaOS, as a phone's does an app sent to the background: every app's day
    /// is kept, and every app is frozen, at once or once the policy's grace period is over.
    /// Resolves once the days are kept and the work the apps gave the GPU is done; at once where
    /// WaOS has shut down.
    pub fn suspend(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let services = self.inner.services().ok();
        let suspended = services.map(|services| {
            let gpu_work_done = services.app_instances.suspend();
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

    /// The system resumes WaOS: every app frozen by [`suspend`](Self::suspend) runs again, unless
    /// the policy freezes it still, as one hidden long enough.
    pub fn resume(&self) {
        if let Ok(services) = self.inner.services() {
            services.app_instances.resume();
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
/// compiling with `compiler`; Permissions; the
/// sources, read through `proxy`; app storage, making the apps' own folders in `app_folders`; and
/// the activity record. The first steps of
/// [`WaOS::start`], which a test that never runs an app takes alone.
pub(crate) fn open_domains(
    stores: Stores,
    app_folders: &Path,
    compiler: Arc<dyn CodeCompiler>,
    built_in: BTreeSet<ProgramId>,
    proxy: SourceProxy,
) -> Result<Domains> {
    let packages = Arc::new(PackageManager::new(
        stores.installed_apps,
        compiler,
        built_in,
    ));
    let permissions = Permissions::open(stores.settings);
    let sources = Sources::open(stores.sources, proxy).context("opening the sources")?;
    let activity = ActivityRecord::open(stores.activity);
    Ok(Domains {
        packages,
        permissions,
        sources,
        storage: AppStorage::new(app_folders),
        activity,
    })
}

/// Installs `apps`, the built-in apps WaOS carries, each unless that version is installed already,
/// and waits for them, so WaOS starts with every app it carries installed: as Android installs its
/// image's system apps as it boots. A package that does not install is said, and the rest go on.
/// On a thread of its own over `runtime`, since a caller of [`WaOS::start`] may be on one of
/// `runtime`'s.
fn install_built_in_apps(
    manager: &PackageManager,
    apps: Vec<BuiltInApp>,
    runtime: &tokio::runtime::Handle,
) {
    if apps.is_empty() {
        return;
    }
    std::thread::scope(|scope| {
        scope.spawn(|| {
            runtime.block_on(async {
                for app in apps {
                    let shown = app.package.display().to_string();
                    match manager.install_built_in(app).await {
                        Ok(Some(installed)) => tracing::info!(
                            "built-in app {} {} installed",
                            installed.program.manifest.id(),
                            installed.program.manifest.version()
                        ),
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!("the built-in app at {shown} is not installed: {error}")
                        }
                    }
                }
            });
        });
    });
}

/// The engine's compiler, as the package manager is handed it, since neither the engine nor the
/// package manager knows the other.
pub struct EngineCompiler(pub Compiler);

impl CodeCompiler for EngineCompiler {
    fn compile(&self, component: &Path, code: &Path) -> Result<()> {
        self.0.compile(component, code)
    }

    fn is_compiled(&self, component: &Path, code: &Path) -> bool {
        self.0.is_compiled(component, code)
    }
}
