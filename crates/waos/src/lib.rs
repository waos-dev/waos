//! WaOS, the whole, as Android's `SystemServer` starts the system: the services opened over the
//! stores it is handed, in the order each needs the others, each handed what it needs as it is
//! made; the engine started over the shell it is handed, keeping its days in the activity record;
//! and the one owner of what runs, the app instances (`app_instances`). The mailbox the package
//! manager stops an app's instance through is made first, so neither end needs the other, and the
//! mailbox the shell reaches app management through (`app_management`) once the package manager is
//! open, since app management lists what is installed; the app instances answer both.
//!
//! Whatever is outside WaOS (the shell, the library, the dev server) asks `WaOS` alone, and its
//! calls come in groups, one per domain (`WaOS::apps`, `packages`, `sources`, `settings`,
//! `activity`), each a borrow of `WaOS` holding that domain's calls: a rule that spans services
//! lives in a call, and no service is handed out. The services' words the calls use are the
//! public modules [`packages`], [`permissions`] and [`sources`], which hold types alone.
//!
//! What differs between one WaOS and another is passed in: where each service keeps what it owns
//! ([`Stores`]); where the apps' own folders are, where their views usually go, and how WaOS
//! compiles, reaches the network and keeps time ([`Config`]); what asks the user; the shell,
//! which a caller builds from app management alone; and the device. Tests pass the tests' compiler, their prompts and their shells
//! (`testing`).
//!
//! WaOS ends in order ([`WaOS::shut_down`]): the app instances refuse every open from then on,
//! whichever way it comes, and stop every app and wait for it; the tasks answering app
//! management's calls and the package manager's stops end, each call from then on answered at
//! once; and every app's day is kept. The tasks answering the two mailboxes hold the
//! app instances, which hold the engine, whose shell holds the mailboxes' other ends, so `WaOS`
//! owns those tasks and ends them, at its shut-down or when it is dropped.
//!
//! The invariant: each service is made once, here, from the others it needs, so none is handed
//! another after it is made; the package manager is made before the engine, since the shell reads
//! what it installs, and so the compiler it is handed is made before the engine; and the app
//! instances are made last, from the package manager, Permissions and the engine.

mod app_instances;
mod app_management;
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

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    OpenConfiguration, OpenError, OpenPlace, OpenStage, Opened, OpenedFor, RunningInstances,
};
pub use app_management::{AppManagement, Opening};
pub use launch_outputs::{Frames, LaunchOutput};
pub use places::{AppPlace, AppPlaces};
pub use stores::Stores;
pub use waos_activity::WaOSActivity;
pub use waos_apps::WaOSApps;
pub use waos_packages::WaOSPackages;
pub use waos_settings::WaOSSettings;
pub use waos_sources::WaOSSources;

use app_instances::{AppInstances, MailboxTasks, StopMailbox, stop_mailbox};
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
    /// Where WaOS's own tasks run: the app instances' answers to the package manager's stops and to
    /// app management, and their waits for each instance's end.
    pub runtime: tokio::runtime::Handle,
    /// The providers of the machines each app's user may pick for it, each of one kind.
    pub machines: Vec<Arc<dyn Machines>>,
}

/// WaOS, started: its services, the engine, and what runs. The one value whoever started it
/// keeps for as long as WaOS runs, handing each part to what uses it.
pub struct WaOS {
    /// The tasks answering app management's calls and the package manager's stops.
    mailbox_tasks: MailboxTasks,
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
    /// Starts WaOS as `config` says: the services over `stores`; the shell `shell` builds from
    /// app management, with what it keeps, which the permissions ask the user through; the engine
    /// over that shell and `device`; and the app instances. Answers WaOS, and what `shell` kept.
    pub fn start<S>(
        config: Config,
        stores: Stores,
        shell: impl FnOnce(&Arc<dyn AppManagement>) -> Result<(Shell, S)>,
        device: Device,
    ) -> Result<(WaOS, S)> {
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
        let (app_management, app_management_calls) =
            app_management::mailbox(Arc::clone(&domains.packages));
        let app_management = app_management as Arc<dyn AppManagement>;
        let (shell, kept) = shell(&app_management)?;
        let shell = Arc::new(shell);
        let prompts = shell_prompts::ShellPrompts(Arc::clone(&shell));
        domains.permissions.ask_through(Arc::new(prompts))?;
        let engine_config = EngineConfig {
            freeze: config.freeze,
            compiler: config.compiler,
            http_proxy: config.http_proxy,
            time: config.time,
            temporary_folders: config.temporary_folders,
            audit: Some(Arc::new(domains.activity.clone())),
        };
        let engine = Engine::new(engine_config, device).context("starting the engine")?;
        engine
            .set_shell(shell)
            .context("handing the engine its shell")?;
        let engine = Arc::new(engine);
        let environments = AppEnvironments::new(
            config.machines,
            Arc::clone(&engine),
            domains.permissions.clone(),
            domains.storage.clone(),
        );
        let (app_instances, mailbox_tasks) = AppInstances::new(
            &domains,
            Arc::clone(&engine),
            Arc::clone(&environments),
            config.places.clone(),
            stop_requests,
            app_management_calls,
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
        let waos = WaOS {
            mailbox_tasks,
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
        Ok((waos, kept))
    }

    /// What runs: opening an app, stopping one, and what runs and opens.
    pub fn apps(&self) -> WaOSApps<'_> {
        WaOSApps { waos: self }
    }

    /// What is installed, and every change of it.
    pub fn packages(&self) -> WaOSPackages<'_> {
        WaOSPackages { waos: self }
    }

    /// The sources the user added, and what each lists.
    pub fn sources(&self) -> WaOSSources<'_> {
        WaOSSources { waos: self }
    }

    /// What the user lets each app use, and the questions being asked.
    pub fn settings(&self) -> WaOSSettings<'_> {
        WaOSSettings { waos: self }
    }

    /// What each app did.
    pub fn activity(&self) -> WaOSActivity<'_> {
        WaOSActivity { waos: self }
    }

    /// Where each app's views go.
    pub fn places(&self) -> &AppPlaces {
        &self.places
    }

    /// The system suspends WaOS, as a phone's does an app sent to the background: every app's day
    /// is kept, and every app is frozen at once. Resolves once the days are kept and the work the
    /// apps gave the GPU is done.
    pub fn suspend(&self) -> impl Future<Output = ()> + Send + 'static {
        let gpu_work_done = self.engine.suspend();
        let engine = Arc::clone(&self.engine);
        // Writes files.
        let kept = self.runtime.spawn_blocking(move || engine.keep_every_day());
        async move {
            gpu_work_done.await;
            // A runtime shutting down has nobody left to keep days for.
            let _ = kept.await;
        }
    }

    /// The system resumes WaOS: every app frozen by [`suspend`](Self::suspend) runs again.
    pub fn resume(&self) {
        self.engine.resume();
    }

    /// Ends WaOS in order, once awaited: the app instances refuse every open from then on and stop
    /// every app and wait for it, the tasks answering app management and the package manager's
    /// stops end, and every app's day is kept. Resolves once all that is done, on WaOS's
    /// own runtime whoever awaits it; dropped unawaited, it does nothing. As a quit agreed to, or
    /// a daemon ending, does before its process ends.
    pub fn shut_down(&self) -> impl Future<Output = ()> + Send + 'static {
        let tasks = self.mailbox_tasks.clone();
        let (instances, engine) = (Arc::clone(&self.app_instances), Arc::clone(&self.engine));
        let runtime = self.runtime.clone();
        async move {
            let ending = runtime.spawn(async move {
                instances.shut_down().await;
                tasks.app_management.end().await;
                tasks.stops.end().await;
                // Writes files.
                let kept = tokio::task::spawn_blocking(move || engine.keep_every_day());
                // A runtime shutting down has nobody left to keep days for.
                let _ = kept.await;
            });
            // A runtime shutting down has ended the shut-down with everything else.
            let _ = ending.await;
        }
    }
}

/// A WaOS dropped without its shut-down ends the tasks answering its mailboxes, which would
/// otherwise keep the app instances, the engine and its shell for as long as the runtime runs.
impl Drop for WaOS {
    fn drop(&mut self) {
        self.mailbox_tasks.cancel();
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
