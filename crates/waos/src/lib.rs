//! WaOS, the whole, as Android's `SystemServer` starts the system: the services opened over the
//! stores it is handed, in the order each needs the others, each handed what it needs as it is
//! made; the engine started over the shell it is handed, keeping its days in the activity record;
//! and the one owner of what runs, the app instances (`app_instances`). The mailbox the package
//! manager stops an app's instance through is made first, so neither end needs the other, and the
//! mailbox the shell reaches app management through (`app_management`) once the package manager is
//! open, since app management lists what is installed; the app instances answer both.
//!
//! What differs between one WaOS and another is passed in: where each service keeps what it owns
//! ([`Stores`]); where the apps' own folders are, where their views usually go, and how WaOS
//! compiles, reaches the network and keeps time ([`Config`]); what asks the user; the machine as
//! it starts, this computer's capabilities, and the shell, which a caller builds from app
//! management alone. Tests pass the tests' compiler, their prompts and their shells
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
mod machine_facts;
mod places;
mod quitting;
#[cfg(test)]
mod shut_down_tests;
mod stores;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use waos_engine::{
    AudioDevices, Compiler, Engine, EngineConfig, EngineTime, FreezePolicy, HttpProxy,
    PlatformState, Shell,
};
use waos_local::LocalCapabilities;
use waos_services::activity::ActivityRecord;
use waos_services::app_storage::AppStorage;
use waos_services::packages::{CodeCompiler, InstalledApps, PackageManager};
use waos_services::permissions::{Permissions, Prompts};
use waos_services::sources::{SourceProxy, Sources};

pub use app_instances::{
    AppInstances, OpenConfiguration, OpenError, OpenPlace, OpenStage, Opened, OpenedFor,
    RunningInstances,
};
pub use app_management::{AppManagement, Opening};
pub use environments::AppEnvironments;
pub use launch_outputs::{Frames, LaunchOutput, LaunchOutputs};
pub use places::{AppPlace, AppPlaces};
pub use stores::Stores;

use app_instances::{MailboxTasks, StopMailbox, stop_mailbox};

/// Where a WaOS keeps the apps' folders, where their views usually go, and how it compiles,
/// reaches the network and keeps time.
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
}

/// WaOS, started: its services, the engine, and what runs. The one value whoever started it
/// keeps for as long as WaOS runs, handing each part to what uses it.
pub struct WaOS {
    /// The tasks answering app management's calls and the package manager's stops.
    mailbox_tasks: MailboxTasks,
    app_instances: Arc<AppInstances>,
    app_management: Arc<dyn AppManagement>,
    packages: Arc<PackageManager>,
    permissions: Permissions,
    sources: Sources,
    storage: AppStorage,
    activity: ActivityRecord,
    engine: Arc<Engine>,
    environments: Arc<AppEnvironments>,
    places: AppPlaces,
    /// Where WaOS's own tasks run, its shut-down among them.
    runtime: tokio::runtime::Handle,
}

impl WaOS {
    /// Starts WaOS as `config` says: the services over `stores`, asking the user through
    /// `prompts`; the shell `shell` builds from app management, with what it keeps; the engine over
    /// that shell on the machine `platform` says; and the app instances, whose apps run with
    /// `capabilities`, `audio` their sound devices. Answers WaOS, and what `shell` kept.
    pub fn start<S>(
        config: Config,
        stores: Stores,
        prompts: Arc<dyn Prompts>,
        platform: PlatformState,
        capabilities: LocalCapabilities,
        audio: Option<Arc<dyn AudioDevices>>,
        shell: impl FnOnce(&Arc<dyn AppManagement>) -> Result<(Shell, S)>,
    ) -> Result<(WaOS, S)> {
        let (stops, stop_requests) = stop_mailbox();
        let domains = open_domains(
            stores,
            &config.app_folders,
            config.install_compiler,
            stops,
            config.source_proxy,
            prompts,
        )?;
        let (app_management, app_management_calls) =
            app_management::mailbox(Arc::clone(&domains.packages));
        let app_management = app_management as Arc<dyn AppManagement>;
        let (shell, kept) = shell(&app_management)?;
        let engine_config = EngineConfig {
            freeze: config.freeze,
            compiler: config.compiler,
            http_proxy: config.http_proxy,
            time: config.time,
            temporary_folders: config.temporary_folders,
            audit: Some(Arc::new(domains.activity.clone())),
        };
        let engine = Engine::new(engine_config, shell, platform).context("starting the engine")?;
        let engine = Arc::new(engine);
        let environments = AppEnvironments::new(
            capabilities,
            audio,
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
        let Domains {
            packages,
            permissions,
            sources,
            storage,
            activity,
        } = domains;
        let waos = WaOS {
            mailbox_tasks,
            app_instances,
            app_management,
            packages,
            permissions,
            sources,
            storage,
            activity,
            engine,
            environments,
            places: config.places,
            runtime: config.runtime,
        };
        Ok((waos, kept))
    }

    /// What runs: at most one instance per installed app, and every way of opening one.
    pub fn app_instances(&self) -> &Arc<AppInstances> {
        &self.app_instances
    }

    /// What is installed and what runs, as a shell and the library open and stop apps.
    pub fn app_management(&self) -> &Arc<dyn AppManagement> {
        &self.app_management
    }

    /// What is installed, and every change of it.
    pub fn packages(&self) -> &Arc<PackageManager> {
        &self.packages
    }

    /// What the user lets each app use, and the questions being asked.
    pub fn permissions(&self) -> &Permissions {
        &self.permissions
    }

    /// The sources the user added, and what each lists.
    pub fn sources(&self) -> &Sources {
        &self.sources
    }

    /// Each app's own folders.
    pub fn storage(&self) -> &AppStorage {
        &self.storage
    }

    /// What each app did, which the engine keeps its days in.
    pub fn activity(&self) -> &ActivityRecord {
        &self.activity
    }

    /// The engine the apps run on.
    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// What each app runs with.
    pub fn environments(&self) -> &Arc<AppEnvironments> {
        &self.environments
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
pub struct Domains {
    pub packages: Arc<PackageManager>,
    pub permissions: Permissions,
    pub sources: Sources,
    pub storage: AppStorage,
    pub activity: ActivityRecord,
}

/// The services over `stores`, opened in the order each needs the other: the package manager,
/// compiling with `compiler` and stopping an app's instance through `stops`; Permissions, asking the
/// user through `prompts` and following the package manager's record; the sources, read through
/// `proxy`; app storage, making the apps' own folders in `app_folders`; and the activity record,
/// recording as Permissions say, of the apps the package manager holds. The first steps of
/// [`WaOS::start`], which a test that never runs an app takes alone.
pub(crate) fn open_domains(
    stores: Stores,
    app_folders: &Path,
    compiler: Arc<dyn CodeCompiler>,
    stops: StopMailbox,
    proxy: SourceProxy,
    prompts: Arc<dyn Prompts>,
) -> Result<Domains> {
    let packages = Arc::new(PackageManager::new(
        stores.installed_apps,
        compiler,
        Arc::new(stops),
    ));
    let permissions = Permissions::open(
        stores.settings,
        prompts,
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
