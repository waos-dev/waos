//! WaOS shut down in a test's WaOS kept in memory: every app is stopped and waited for; a
//! shut-down asked for again ends nothing more and resolves once the first is done; a call
//! through a handle from then on answers that WaOS has shut down; and WaOS, shut down or dropped,
//! lets go of its engine and its shell, though the shell holds a handle of it.

use std::path::Path;
use std::sync::{Arc, Weak};

use crate::services::packages::AppInMemory;
use futures::FutureExt as _;
use waos_engine::bindings::wasdk::platform::views::ViewError;
use waos_engine::{AppInstance, Device, Engine, ExitStatus, ViewPlacement, ViewRequest};
use waos_package::ProgramId;

use crate::testing::engine::{self, REFUSAL};
use crate::testing::installs;
use crate::testing::{Setup, start, start_with_no_windows};
use crate::{OpenConfiguration, OpenedFor, ShutDown, WaOS, WaOSHandle};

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
    let opened = waos
        .handle()
        .apps()
        .unwrap()
        .open(&forever_id(), configuration)
        .await;
    let instance = opened.expect("it opens").instance().clone();

    waos.shut_down().await;

    assert!(matches!(instance.wait().await, ExitStatus::Stopped));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shut_down_asked_for_again_ends_nothing_more_and_waits_for_the_first() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_forever(folder.path());
    let configuration = OpenConfiguration::new(OpenedFor::User);
    let opened = waos
        .handle()
        .apps()
        .unwrap()
        .open(&forever_id(), configuration)
        .await;
    let instance = opened.expect("it opens").instance().clone();
    let first = waos.shut_down();

    waos.shut_down().await;

    assert!(
        matches!(instance.wait().now_or_never(), Some(ExitStatus::Stopped)),
        "the second resolves once the first's end is done"
    );
    first.await;
    waos.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handle_used_once_waos_is_shut_down_is_told_so() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_forever(folder.path());
    let handle = waos.handle();

    waos.shut_down().await;

    assert_eq!(handle.apps().err(), Some(ShutDown));
    assert_eq!(handle.packages().err(), Some(ShutDown));
}

/// A placement that keeps a handle of its WaOS, as every system's shell does, and makes no
/// windows; and what tells whether the shell is gone.
struct PlacementWithHandle {
    _waos: WaOSHandle,
    _alive: Arc<()>,
}

impl ViewPlacement for PlacementWithHandle {
    fn view_requested(&self, _app: &AppInstance, _request: ViewRequest) -> Result<(), ViewError> {
        Err(ViewError::Failed(REFUSAL.to_owned()))
    }
}

/// A test's WaOS with nothing installed, its shell keeping a handle of it; with what tells whether
/// its engine and its shell are gone.
fn with_a_shell_keeping_a_handle(folder: &Path) -> (WaOS, Weak<Engine>, Weak<()>) {
    let runtime = tokio::runtime::Handle::current();
    let waos = start(
        Setup::in_memory(folder, Vec::new(), runtime),
        Device::default(),
    );
    let alive = Arc::new(());
    let placement = PlacementWithHandle {
        _waos: waos.handle(),
        _alive: Arc::clone(&alive),
    };
    waos.set_shell(engine::shell(Arc::new(placement))).unwrap();
    let engine = Arc::downgrade(&waos.handle().services().unwrap().engine);
    (waos, engine, Arc::downgrade(&alive))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waos_shut_down_lets_go_of_its_engine_and_its_shell() {
    let folder = tempfile::tempdir().unwrap();
    let (waos, engine, shell) = with_a_shell_keeping_a_handle(folder.path());

    waos.shut_down().await;

    assert!(engine.upgrade().is_none(), "the engine is gone");
    assert!(shell.upgrade().is_none(), "the shell is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handle_its_shell_holds_keeps_no_waos_once_its_owner_is_dropped() {
    let folder = tempfile::tempdir().unwrap();
    let (waos, engine, shell) = with_a_shell_keeping_a_handle(folder.path());

    drop(waos);

    assert!(engine.upgrade().is_none(), "the engine is gone");
    assert!(shell.upgrade().is_none(), "the shell is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_shell_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let waos = with_forever(folder.path());

    let second = waos.set_shell(engine::shell(Arc::new(engine::NoWindows)));

    assert!(second.is_err(), "WaOS keeps the shell it has");
}
