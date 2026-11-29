//! Opening an app held for an inspector, as `wasdk:inspect` asks: the installed app the id names, a
//! development install's among them, opened held in place of its instance running
//! (`app_instances`), and answered once it is linked, so the inspector can listen to it from its
//! first instruction.
//!
//! The invariant: an app is opened only by the id of one installed, so an inspector starts nothing
//! WaOS does not already know as that app.

use std::sync::Arc;

use crate::services::packages::PackageManager;
use anyhow::Context as _;
use waos_capabilities::AppHold;
use waos_capabilities::wit::wasdk::inspect::devices::StartError;
use waos_package::ProgramId;

use crate::app_instances::{AppInstances, OpenConfiguration, OpenedFor};

/// What opening an app held needs of WaOS.
#[derive(Clone)]
pub struct HeldStarts {
    pub instances: Arc<AppInstances>,
    pub packages: Arc<PackageManager>,
}

impl HeldStarts {
    /// Opens the app `id` held, in place of its instance running, and answers what holds it once
    /// it is linked.
    pub async fn start(&self, id: &str) -> Result<AppHold, StartError> {
        let id: ProgramId = id.parse().map_err(|_| StartError::Unknown)?;
        tracing::info!(%id, "an inspector asks to start it held");
        if self.packages.installed_program(&id).is_none() {
            return Err(StartError::Unknown);
        }
        let configuration = OpenConfiguration {
            replaces_running: true,
            held: true,
            ..OpenConfiguration::new(OpenedFor::Development)
        };
        let opened = self.instances.open(&id, configuration).await;
        let held = (opened.map_err(anyhow::Error::from))
            .and_then(|opened| opened.held().context("a held open holds the app"));
        let mut held = held.map_err(|error| {
            tracing::info!(%id, "a held start refused: {error:#}");
            StartError::Failed(format!("{error:#}"))
        })?;
        held.linked().await;
        Ok(AppHold::new(held))
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;
    use waos_engine::TraceKind;

    use super::*;
    use waos_capabilities::InspectedApps;

    use crate::inspected_apps::AppsOnThisComputer;
    use crate::testing::installs;
    use crate::testing::{self, Setup};

    #[tokio::test(flavor = "multi_thread")]
    async fn an_inspector_starts_an_installed_app_held_in_place_of_the_one_running_and_ends_it() {
        let folder = tempfile::tempdir().unwrap();
        let id: ProgramId = "dev.example.forever".parse().unwrap();
        let forever = installs::built_app(waos_test_programs::FOREVER, id.as_str(), "Forever");
        let runtime = tokio::runtime::Handle::current();
        let setup = Setup::in_memory(folder.path(), vec![forever], runtime);
        let started = testing::start_with_no_windows(setup);
        let (runs, packages) = (
            Arc::clone(&started.services().app_instances),
            Arc::clone(&started.services().packages),
        );
        let starts = HeldStarts {
            instances: Arc::clone(&runs),
            packages,
        };
        // What an inspector sees, as its instance is handed it.
        let programs = AppsOnThisComputer::new(
            started.services().storage.clone(),
            started.services().permissions.clone(),
            starts,
            tokio::runtime::Handle::current(),
        );

        let held = programs.start_held(id.as_str()).await.unwrap();
        let program = runs.instance(&id).expect("among the runs");
        let mut output = program.trace(TraceKind::Output).expect("linked");
        drop(held);
        let first = output.next().await.expect("its first write");
        let json = serde_json::to_value(&first).unwrap();
        let bytes: Vec<u8> = serde_json::from_value(json["bytes"].clone()).unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes), "count 1048576\n");

        let again = programs.start_held(id.as_str()).await.unwrap();
        assert!(
            matches!(program.ended().await, waos_engine::ProgramEnd::Stopped),
            "the run before is stopped first"
        );
        let started_again = runs.instance(&id).expect("the new run");
        drop(again);
        assert!(
            matches!(
                programs.start_held("dev.example.never-sent").await,
                Err(StartError::Unknown)
            ),
            "an id not installed"
        );
        programs.end(id.as_str()).await;
        assert!(
            matches!(
                started_again.ended().await,
                waos_engine::ProgramEnd::Stopped
            ),
            "ended by an inspector"
        );
        assert!(runs.instance(&id).is_none(), "and out of the runs");
    }
}
