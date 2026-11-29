//! What runs ([`WaOSApps`]): opening an app, stopping one, what runs and what opens, a running
//! app's instance, and what an app a developer launched writes. An open and a stop run on WaOS's
//! own runtime whoever awaits them, so a caller on any thread, inside a runtime or not, calls
//! them alike.

use std::sync::Arc;

use tokio::sync::watch;
use waos_engine::AppInstance;
use waos_package::ProgramId;

use crate::{
    LaunchOutput, OpenConfiguration, OpenError, Opened, Opening, RunningInstances, Services,
};

/// WaOS's calls about what runs.
pub struct WaOSApps {
    pub(crate) waos: Arc<Services>,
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
        let (instances, app_of_the_open) = (Arc::clone(&self.waos.app_instances), app.clone());
        let app = app.clone();
        let opening =
            (self.waos.runtime).spawn(async move { instances.open(&app, configuration).await });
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
        self.waos.app_instances.opening()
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
}
