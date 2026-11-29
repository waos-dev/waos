//! What runs ([`WaOSApps`]): opening an app, stopping one, what runs and what opens, a running
//! app's instance, and what an app a developer launched writes. An open and a stop run on WaOS's
//! own runtime whoever awaits them, so a caller on any thread, inside a runtime or not, calls
//! them alike.
//!
//! Opening an app is one use case over three owners, each asked in order as macOS's `NSWorkspace`
//! opens an app: the package manager says whether it is installed and loads its installed
//! version (an open made while the app installs waits for the install to end, then loads what it
//! installed); then the app instances start it, or find the one running and leave it as it is:
//! opened again by the user, it is told so, with a request to open neither files nor links, as
//! macOS's reopen event and Android's `onNewIntent` tell an app, and the shell that asked brings
//! its windows forward. What it runs with is made only as it starts, by the closure
//! the app instances run in the app's turn: its place set where the open says (an open from an
//! icon or for an inspector sets it, a launch leaves it as it was), the grants of its own settings
//! and its own folders, the machines, its arguments and variables, and, for an inspector, the
//! apps it sees. A tool, an app its manifest declares has no UI, opened by the user from an icon
//! is refused: no opening here has a terminal for its input and output. A start the app instances
//! find outdated, an install or a removal having landed since the load, is loaded again from
//! what is installed now.

use std::sync::Arc;

use tokio::sync::watch;
use waos_capabilities::{AppFiles, InspectedApps};
use waos_engine::{AppInstance, OpenRequest, ProgramEnvironment, Role};
use waos_package::{ProgramId, ProgramKind};

use crate::app_instances::{Start, StartError};
use crate::inspected_apps::AppsOnThisComputer;
use crate::opens::{Open, OpenStage};
use crate::services::packages::InstalledProgram;
use crate::{
    LaunchOutput, OpenConfiguration, OpenError, OpenPlace, Opened, OpenedFor, Opening,
    RunningInstances, Services, WaOSHandle,
};

/// WaOS's calls about what runs.
pub struct WaOSApps {
    pub(crate) waos: Arc<Services>,
    /// The handle these calls were taken from, which an inspector the open starts is handed.
    pub(crate) handle: WaOSHandle,
}

impl WaOSApps {
    /// Opens the installed app `app` as `configuration` asks; answers its instance once it has
    /// started, or the one running where the configuration leaves it, or why it did not open: an
    /// app not installed is an error.
    pub async fn open(
        &self,
        app: &ProgramId,
        configuration: OpenConfiguration,
    ) -> Result<Opened, OpenError> {
        let (waos, handle) = (Arc::clone(&self.waos), self.handle.clone());
        let (app, app_of_the_open) = (app.clone(), app.clone());
        let opening = (self.waos.runtime)
            .spawn(async move { open(&waos, &handle, &app, configuration).await });
        match opening.await {
            Ok(opened) => opened,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            // A runtime shutting down has ended the open with everything else.
            Err(_) => Err(OpenError::ShuttingDown(app_of_the_open)),
        }
    }

    /// Stops the instance of `app`, where one runs, and answers once it has ended, with whether
    /// one ran.
    pub async fn stop(&self, app: &ProgramId) -> bool {
        let (instances, app) = (Arc::clone(&self.waos.app_instances), app.clone());
        let stopping = (self.waos.runtime).spawn(async move { instances.stop(&app).await });
        match stopping.await {
            Ok(stopped) => stopped,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            // A runtime shutting down has stopped every app with everything else.
            Err(_) => true,
        }
    }

    /// The instances running now, and each change of them from now on.
    pub fn running(&self) -> watch::Receiver<RunningInstances> {
        self.waos.app_instances.running()
    }

    /// The opens under way now, each with its stage, and each change of them from now on.
    pub fn opening(&self) -> watch::Receiver<Opening> {
        self.waos.opens.stages()
    }

    /// The instance of `app` running now, if one is, to drive or read it.
    pub fn instance(&self, app: &ProgramId) -> Option<AppInstance> {
        self.waos.app_instances.instance(app)
    }

    /// What the last run of `app` writes, and how it ended, while it runs and after it ended
    /// until one attach heard how: an ended run's output is handed out once.
    pub fn output(&self, app: &ProgramId) -> Option<Arc<LaunchOutput>> {
        self.waos.app_instances.output(app)
    }

    /// What `app` sees of the files while it does not run, as an inspector reads it: its own
    /// folders and the grants of its settings; none for an app that never ran, installed or not.
    pub(crate) fn files_of(&self, app: &ProgramId) -> Option<AppFiles> {
        let waos = &self.waos;
        if !waos.storage.keeps_folders_of(app) {
            return None;
        }
        let name = (waos.packages.installed_program(app))
            .map_or_else(|| app.to_string(), |installed| installed.name());
        Some(AppFiles {
            folders: waos.storage.folders(app).ok(),
            grants: Some(waos.permissions.of(app, &name)),
        })
    }
}

/// [`WaOSApps::open`], on WaOS's runtime, told among the opens under way while it lasts.
async fn open(
    waos: &Services,
    handle: &WaOSHandle,
    app: &ProgramId,
    configuration: OpenConfiguration,
) -> Result<Opened, OpenError> {
    if waos.packages.installed_program(app).is_none() {
        return Err(OpenError::NotInstalled(app.clone()));
    }
    let open = Open::begin(&waos.opens, app);
    let opened_for = configuration.opened_for;
    let opened = open_now(waos, handle, app, &configuration, &open).await;
    // A developer's tool says what it asked for itself; the library says what the user did.
    let opened = opened.map_err(|error| match (error, opened_for) {
        (OpenError::Failed(error), OpenedFor::User | OpenedFor::HandOver) => {
            OpenError::Failed(error.context(format!("{app} could not be opened")))
        }
        (error, _) => error,
    })?;
    match &opened {
        Opened::Started { .. } => tracing::info!(%app, "started"),
        Opened::RunningAlready(instance) if opened_for == OpenedFor::User => {
            tracing::info!(%app, "opened again while it runs: told so");
            instance.open_requested(OpenRequest::default());
        }
        Opened::RunningAlready(_) => {
            tracing::info!(%app, "asked to open while it runs: left as it is");
        }
    }
    Ok(opened)
}

/// [`open`], told as `open`: the app's installed version loaded, once no install of it is under
/// way, and started; loaded again where an install or a removal landed meanwhile.
async fn open_now(
    waos: &Services,
    handle: &WaOSHandle,
    app: &ProgramId,
    configuration: &OpenConfiguration,
    open: &Open,
) -> Result<Opened, OpenError> {
    loop {
        if !configuration.replaces_running
            && let Some(instance) = waos.app_instances.instance(app)
        {
            return Ok(Opened::RunningAlready(instance));
        }
        installs_of(waos, app).await;
        let (engine, name) = (Arc::clone(&waos.engine), app.clone());
        let loaded = (waos.packages)
            .load(app, open.set_later(OpenStage::Optimizing), move |version| {
                let program = engine.load(&version.component(), &version.code())?;
                Ok(program.named(name.as_str()))
            })
            .await;
        open.set(OpenStage::Starting);
        let loaded = (loaded.map_err(OpenError::Failed)?)
            .ok_or_else(|| OpenError::NotInstalled(app.clone()))?;
        if configuration.opened_for == OpenedFor::User
            && loaded.installed.manifest.kind() != ProgramKind::App
        {
            return Err(OpenError::Tool(app.clone()));
        }
        let inspects = loaded.opened.roles().contains(&Role::Inspector);
        let start = Start {
            program: loaded.opened,
            sequence: loaded.sequence,
            replaces_running: configuration.replaces_running,
            held: configuration.held,
        };
        let environment = || {
            environment_of(
                waos,
                handle,
                app,
                &loaded.installed,
                configuration,
                inspects,
            )
        };
        match waos.app_instances.start(app, start, environment).await {
            Ok(opened) => return Ok(opened),
            Err(StartError::Outdated) => {
                tracing::info!(%app, "installed again as it opened: loaded again");
            }
            Err(StartError::ShuttingDown) => return Err(OpenError::ShuttingDown(app.clone())),
            Err(StartError::Failed(error)) => return Err(OpenError::Failed(error)),
        }
    }
}

/// Resolves once no install of the app `app` is under way, so an open made while it installs
/// opens what it installed, rather than the version it replaces, which the install would stop.
async fn installs_of(waos: &Services, app: &ProgramId) {
    let mut installing = waos.packages.sessions();
    // A package manager gone has nothing under way.
    let _ = installing
        .wait_for(|sessions| !sessions.iter().any(|session| &session.app == app))
        .await;
}

/// What `app`, installed as `installed`, runs with as `configuration` opens it: its views going
/// where the configuration says; the grants of its settings, its questions naming it as its user
/// knows it, and its own folders, made at its first run; the machines; its arguments and
/// variables; and where it `inspects`, the apps on this computer as an inspector sees them,
/// through `handle`. Made only for a start, in the app's turn.
fn environment_of(
    waos: &Services,
    handle: &WaOSHandle,
    app: &ProgramId,
    installed: &InstalledProgram,
    configuration: &OpenConfiguration,
    inspects: bool,
) -> anyhow::Result<ProgramEnvironment> {
    match configuration.place {
        OpenPlace::AsItWas => {}
        OpenPlace::Usual => waos.places.set(app, waos.places.usual()),
        OpenPlace::Named(place) => waos.places.set(app, place),
    }
    let environment = waos.environments.of(app, &installed.name())?;
    let inspected = inspects.then(|| {
        let apps = AppsOnThisComputer::new(handle.clone(), waos.runtime.clone());
        Arc::new(apps) as Arc<dyn InspectedApps>
    });
    Ok(ProgramEnvironment {
        arguments: configuration.arguments.clone(),
        variables: configuration.variables.clone(),
        inspected,
        ..environment
    })
}

#[cfg(test)]
mod tests;
