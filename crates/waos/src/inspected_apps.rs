//! The apps an inspector sees on this computer, which WaOS's open hands the instance of an app
//! that asks for the inspector role, as it reaches WaOS: through a handle, as the shell does. Every
//! app installed, by the package manager's manifests; every one running, by the app instances, one
//! not installed by its id alone; each change to them as it happens, an install or a removal as
//! the package manager announces it, whoever made it, a start or an end as the app instances list
//! it; each one's icon, read as it is asked for; an app opened held, as `wasdk:inspect` asks, in
//! place of its instance running and answered once it is linked, or ended, on the runtime the
//! inspector was started on, so it outlives the inspector that asked; and what an app that does
//! not run sees of the files, by the folders app storage keeps and its permissions. Once WaOS has
//! shut down, an inspector sees nothing.
//!
//! The invariants: an app is named by its id, as the app instances name the instance they run, so
//! what an inspector reads of a running one the engine finds under that name; and an app is opened
//! held only by the id of one installed, so an inspector starts nothing WaOS does not already know
//! as that app.

use std::collections::BTreeSet;

use crate::services::packages::InstalledProgram;
use anyhow::Context as _;
use futures::future::{BoxFuture, ready};
use futures::stream::{self, BoxStream};
use futures::{FutureExt, StreamExt};
use waos_capabilities::wit::wasdk::inspect::devices::{Program, ProgramChange, StartError};
use waos_capabilities::{AppFiles, AppHold, InspectedApps};
use waos_package::ProgramId;

use crate::WaOSHandle;
use crate::app_instances::{OpenConfiguration, OpenedFor, RunningInstances};

/// What this computer is called to an inspector, as its machine is to a program.
const THIS_COMPUTER: &str = "This computer";

/// The apps on this computer, as an inspector sees them.
pub struct AppsOnThisComputer {
    waos: WaOSHandle,
    /// The runtime a start or an end runs on, which outlives the inspector that asked.
    runtime: tokio::runtime::Handle,
}

impl AppsOnThisComputer {
    /// The apps of the WaOS `waos` names, opened held and ended on `runtime`.
    pub fn new(waos: WaOSHandle, runtime: tokio::runtime::Handle) -> AppsOnThisComputer {
        AppsOnThisComputer { waos, runtime }
    }
}

impl InspectedApps for AppsOnThisComputer {
    fn device_name(&self) -> String {
        THIS_COMPUTER.to_owned()
    }

    fn apps(&self) -> BoxFuture<'static, Vec<Program>> {
        let (Ok(packages), Ok(apps)) = (self.waos.packages(), self.waos.apps()) else {
            return ready(Vec::new()).boxed();
        };
        let running = ids_running(&apps.running().borrow());
        async move {
            // The installed apps are read from their files.
            let installed = tokio::task::spawn_blocking(move || packages.installed())
                .await
                .unwrap_or_default();
            listed(&installed, &running)
        }
        .boxed()
    }

    fn app_changes(&self) -> BoxStream<'static, ProgramChange> {
        stream::select(installs_changes(&self.waos), runs_changes(&self.waos)).boxed()
    }

    fn start_held(&self, id: &str) -> BoxFuture<'static, Result<AppHold, StartError>> {
        let (waos, id) = (self.waos.clone(), id.to_owned());
        let starting = self
            .runtime
            .spawn(async move { start_held(&waos, &id).await });
        async move {
            starting
                .await
                .unwrap_or_else(|_| Err(StartError::Failed("the start was cut short".to_owned())))
        }
        .boxed()
    }

    fn end(&self, id: &str) -> BoxFuture<'static, ()> {
        let (Ok(id), Ok(apps)) = (id.parse::<ProgramId>(), self.waos.apps()) else {
            return ready(()).boxed();
        };
        let ending = self.runtime.spawn(async move {
            tracing::info!(%id, "ended from an inspector");
            apps.stop(&id).await;
        });
        async move {
            // A cut short end has nothing more to wait for.
            let _ = ending.await;
        }
        .boxed()
    }

    fn icon(&self, id: &str) -> BoxFuture<'static, Option<Vec<u8>>> {
        let (Ok(id), Ok(packages)) = (id.parse::<ProgramId>(), self.waos.packages()) else {
            return ready(None).boxed();
        };
        async move {
            // The package manager may read the icon from its file.
            tokio::task::spawn_blocking(move || packages.icon(&id))
                .await
                .ok()
                .flatten()
                .map(|icon| icon.to_vec())
        }
        .boxed()
    }

    fn files(&self, id: &str) -> Option<AppFiles> {
        let id: ProgramId = id.parse().ok()?;
        self.waos.apps().ok()?.files_of(&id)
    }
}

/// Opens the app `id` of `waos` held, in place of its instance running, and answers what holds it
/// once it is linked, so the inspector can listen to it from its first instruction.
async fn start_held(waos: &WaOSHandle, id: &str) -> Result<AppHold, StartError> {
    let id: ProgramId = id.parse().map_err(|_| StartError::Unknown)?;
    tracing::info!(%id, "an inspector asks to start it held");
    let shut_down = |_| StartError::Failed("WaOS has shut down".to_owned());
    if waos.packages().map_err(shut_down)?.get(&id).is_none() {
        return Err(StartError::Unknown);
    }
    let configuration = OpenConfiguration {
        replaces_running: true,
        held: true,
        ..OpenConfiguration::new(OpenedFor::Development)
    };
    let opened = waos
        .apps()
        .map_err(shut_down)?
        .open(&id, configuration)
        .await;
    let held = (opened.map_err(anyhow::Error::from))
        .and_then(|opened| opened.held().context("a held open holds the app"));
    let mut held = held.map_err(|error| {
        tracing::info!(%id, "a held start refused: {error:#}");
        StartError::Failed(format!("{error:#}"))
    })?;
    held.linked().await;
    Ok(AppHold::new(held))
}

/// Every program installed; then each one running not installed, by its id alone.
fn listed(installed: &[InstalledProgram], running: &BTreeSet<ProgramId>) -> Vec<Program> {
    let installed_ids = ids_of(installed);
    let mut programs: Vec<Program> = installed
        .iter()
        .map(|program| program_of(program, running.contains(program.manifest.id())))
        .collect();
    programs.extend(
        running
            .difference(&installed_ids)
            .map(|id| run_in_development(id.to_string(), true)),
    );
    programs
}

/// A program run in development, not installed, by its id alone.
fn run_in_development(id: String, running: bool) -> Program {
    Program {
        name: id.clone(),
        id,
        version: None,
        running,
    }
}

/// Each install and removal in `waos` from now on, as the package manager announces them: what is
/// new and what is gone since the change before, read from the package manager's files.
fn installs_changes(waos: &WaOSHandle) -> BoxStream<'static, ProgramChange> {
    let Ok(packages) = waos.packages() else {
        return stream::empty().boxed();
    };
    let mut changes = packages.changes();
    // Seen before what is installed is read, so a change between the two is heard.
    changes.borrow_and_update();
    let before = ids_of(&packages.installed());
    let waos = waos.clone();
    stream::unfold(
        (changes, before, waos),
        |(mut changes, before, waos)| async move {
            changes.changed().await.ok()?;
            changes.borrow_and_update();
            let packages = waos.packages().ok()?;
            let installed = tokio::task::spawn_blocking(move || packages.installed())
                .await
                .unwrap_or_default();
            let now = ids_of(&installed);
            let added = installed
                .iter()
                .filter(|program| !before.contains(program.manifest.id()))
                .map(|program| ProgramChange::Added(program_of(program, false)));
            let removed = before
                .difference(&now)
                .map(|id| ProgramChange::Removed(id.to_string()));
            let told: Vec<ProgramChange> = added.chain(removed).collect();
            Some((stream::iter(told), (changes, now, waos)))
        },
    )
    .flatten()
    .boxed()
}

/// Each start and end of a run in `waos` from now on, as the app instances list them.
fn runs_changes(waos: &WaOSHandle) -> BoxStream<'static, ProgramChange> {
    let Ok(apps) = waos.apps() else {
        return stream::empty().boxed();
    };
    let running = apps.running();
    let before = ids_running(&running.borrow());
    stream::unfold((running, before), |(mut running, before)| async move {
        running.changed().await.ok()?;
        let now = ids_running(&running.borrow_and_update());
        let started = now
            .difference(&before)
            .map(|id| ProgramChange::Started(id.to_string()));
        let ended = before
            .difference(&now)
            .map(|id| ProgramChange::Ended(id.to_string()));
        let changes: Vec<ProgramChange> = started.chain(ended).collect();
        Some((stream::iter(changes), (running, now)))
    })
    .flatten()
    .boxed()
}

fn program_of(program: &InstalledProgram, running: bool) -> Program {
    Program {
        id: program.manifest.id().to_string(),
        name: program.name(),
        version: Some(program.manifest.version().to_string()),
        running,
    }
}

fn ids_running(running: &RunningInstances) -> BTreeSet<ProgramId> {
    running.keys().cloned().collect()
}

fn ids_of(installed: &[InstalledProgram]) -> BTreeSet<ProgramId> {
    installed
        .iter()
        .map(|program| program.manifest.id().clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use waos_engine::TraceKind;
    use waos_package::SigningKey;

    use super::*;
    use crate::WaOS;
    use crate::testing::Setup;
    use crate::testing::installs;
    use crate::testing::packages::write_package;
    use crate::testing::start_with_no_windows;

    /// What an inspector sees of a test's WaOS in `folder`, with `apps` installed and nothing
    /// running.
    fn programs_of(
        folder: &std::path::Path,
        apps: Vec<crate::packages::AppInMemory>,
    ) -> (WaOS, AppsOnThisComputer) {
        let setup = Setup::in_memory(folder, apps, tokio::runtime::Handle::current());
        let started = start_with_no_windows(setup);
        let programs = AppsOnThisComputer::new(started.handle(), tokio::runtime::Handle::current());
        (started, programs)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_inspector_sees_each_program_installed_with_its_icon_and_hears_an_install_whoever_makes_it()
     {
        let folder = tempfile::tempdir().unwrap();
        let (started, programs) = programs_of(folder.path(), Vec::new());
        assert!(programs.apps().await.is_empty());
        let mut changes = programs.app_changes();
        let key = SigningKey::generate();
        let package = write_package(
            folder.path(),
            "dev.example.notes",
            "Notes",
            "1.2.0",
            installs::EMPTY_COMPONENT,
            &key,
        );
        // Through the package manager alone, as a headless WaOS's dev server installs, with no
        // library to pass the change on.
        installs::install_package(&started.handle(), &package);
        let notes = Program {
            id: "dev.example.notes".to_owned(),
            name: "Notes".to_owned(),
            version: Some("1.2.0".to_owned()),
            running: false,
        };
        assert_eq!(
            changes.next().await,
            Some(ProgramChange::Added(notes.clone()))
        );
        assert_eq!(programs.apps().await, [notes]);
        let icon = programs.icon("dev.example.notes").await.expect("its icon");
        assert!(icon.starts_with(b"\x89PNG"), "the package's PNG");
        assert_eq!(programs.icon("dev.example.gone").await, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_app_that_does_not_run_has_its_own_folders_and_its_permissions() {
        let folder = tempfile::tempdir().unwrap();
        let (started, programs) = programs_of(folder.path(), Vec::new());
        let key = SigningKey::generate();
        let package = write_package(
            folder.path(),
            "dev.example.notes",
            "Notes",
            "1.2.0",
            installs::EMPTY_COMPONENT,
            &key,
        );
        installs::install_package(&started.handle(), &package);
        let id: ProgramId = "dev.example.notes".parse().unwrap();
        let folders = started.services().storage.folders(&id).unwrap();

        let files = programs.files("dev.example.notes").expect("its files");
        assert_eq!(files.folders, Some(folders), "app storage's folders of it");
        assert!(files.grants.is_some(), "and what its user lets it use");
        assert!(programs.files("dev.example.gone").is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_inspector_starts_an_installed_app_held_in_place_of_the_one_running_and_ends_it() {
        let folder = tempfile::tempdir().unwrap();
        let id: ProgramId = "dev.example.forever".parse().unwrap();
        let forever = installs::built_app(waos_test_programs::FOREVER, id.as_str(), "Forever");
        let (started, programs) = programs_of(folder.path(), vec![forever]);
        let runs = started.handle().apps().unwrap();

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
                programs.start_held("dev.example.neversent").await,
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

    #[test]
    fn a_run_of_a_program_not_installed_is_listed_by_its_id() {
        let running = BTreeSet::from(["dev.example.forever".parse().unwrap()]);
        assert_eq!(
            listed(&[], &running),
            [Program {
                id: "dev.example.forever".to_owned(),
                name: "dev.example.forever".to_owned(),
                version: None,
                running: true,
            }]
        );
    }
}
