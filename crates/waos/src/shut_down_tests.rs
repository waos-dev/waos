//! WaOS shut down in a test's WaOS kept in memory: every app is stopped and waited for, app
//! management refuses an open from then on, and nothing keeps the engine once WaOS is let go of,
//! though its shell holds app management.

use std::path::Path;
use std::sync::Arc;

use crate::services::packages::AppInMemory;
use waos_engine::bindings::wasdk::platform::views::ViewError;
use waos_engine::{AppInstance, Device, ProgramEnd, ViewPlacement, ViewRequest};
use waos_package::ProgramId;

use crate::testing::engine::{self, NoWindows, REFUSAL};
use crate::testing::installs;
use crate::testing::{Setup, start_asking_nobody, start_with_no_windows};
use crate::{AppManagement, OpenConfiguration, OpenedFor, WaOS};

const FOREVER: &str = "dev.example.forever";

fn forever_id() -> ProgramId {
    FOREVER.parse().unwrap()
}

/// A test's WaOS kept in memory with Forever installed, which runs until it is stopped.
fn with_forever(folder: &Path) -> WaOS {
    let forever: AppInMemory = installs::built_app(waos_test_programs::FOREVER, FOREVER, "Forever");
    let runtime = tokio::runtime::Handle::current();
    start_with_no_windows(Setup::in_memory(folder, vec![forever], runtime))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shut_down_stops_every_app_and_waits_for_it() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_forever(folder.path());
    let configuration = OpenConfiguration::new(OpenedFor::User);
    let opened = waos.app_instances.open(&forever_id(), configuration).await;
    let instance = opened.expect("it opens").instance().clone();

    waos.shut_down().await;

    assert!(matches!(instance.ended().await, ProgramEnd::Stopped));
    assert!(waos.app_instances.instance(&forever_id()).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn app_management_refuses_an_open_once_waos_is_shut_down() {
    let folder = tempfile::tempdir().unwrap();
    let forever: AppInMemory = installs::built_app(waos_test_programs::FOREVER, FOREVER, "Forever");
    let runtime = tokio::runtime::Handle::current();
    let setup = Setup::in_memory(folder.path(), vec![forever], runtime);
    let mut handed = None;
    let waos = start_asking_nobody(setup, Device::default(), |app_management| {
        handed = Some(Arc::clone(app_management));
        engine::shell(Arc::new(NoWindows))
    });
    let app_management = handed.expect("the shell is handed app management");

    waos.shut_down().await;
    let configuration = OpenConfiguration::new(OpenedFor::User);
    let opened = app_management.open(forever_id(), configuration).await;

    assert!(opened.is_err(), "nothing opens");
    assert!(waos.app_instances.instance(&forever_id()).is_none());
}

/// A placement that keeps app management, as every system's shell does, and makes no windows.
struct KeepsAppManagement {
    _app_management: Arc<dyn AppManagement>,
}

impl ViewPlacement for KeepsAppManagement {
    fn view_requested(&self, _app: &AppInstance, _request: ViewRequest) -> Result<(), ViewError> {
        Err(ViewError::Failed(REFUSAL.to_owned()))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waos_shut_down_keeps_no_engine_though_its_shell_holds_app_management() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let setup = Setup::in_memory(folder.path(), Vec::new(), runtime);
    let waos = start_asking_nobody(setup, Device::default(), |app_management| {
        let placement = KeepsAppManagement {
            _app_management: Arc::clone(app_management),
        };
        engine::shell(Arc::new(placement))
    });
    let engine = Arc::downgrade(&waos.engine);

    waos.shut_down().await;
    drop(waos);

    assert!(engine.upgrade().is_none(), "the engine is gone");
}
