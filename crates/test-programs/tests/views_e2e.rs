//! Deterministic headless E2E tests for `wasdk:views@0.1.0` backed by `SimulatedDisplay`:
//! - Process without `/svc/views.display` cannot open views.
//! - Process with `DisplayHandle` opens a view via `request-view` + `watch-views`, handles
//!   frame/pointer/close events on `view.events()`, and updates window title and cursor.
//! - Live `RevokeGate` revocation terminates an active guest's `view.events()` stream immediately.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_boot::{AppCatalog, AppEntry, AppManager, AppRunState, LaunchSpec, Stdio, System};
use waos_cap_views::{
    CAP_VIEWS_DISPLAY, Display, DisplayFactory, DisplayHandle, ManagedWindow, PointerDeviceKind,
    PointerEvent, PointerPhase, SimulatedDisplay, ViewEvent, ViewId, WindowManager,
};
use waos_kernel::{ByteWriter, ExitStatus, RevokeGate};

struct BufferSink(Mutex<Vec<u8>>);

impl BufferSink {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Vec::new())))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[async_trait]
impl ByteWriter for BufferSink {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.0.lock().unwrap().extend_from_slice(&bytes);
        Ok(())
    }
}

#[tokio::test]
async fn guest_without_display_capability_cannot_open_views() {
    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();
    let stdout = BufferSink::new();
    let spec = LaunchSpec::new("guest-views")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()));

    let proc = system
        .launch(waos_test_programs::VIEWS_GUEST, spec)
        .await
        .unwrap();
    assert_eq!(proc.wait().await, ExitStatus::Exited(0));
    assert_eq!(stdout.text(), "NO_DISPLAY\n");
}

#[tokio::test]
async fn guest_views_lifecycle_events_window_updates_and_close() {
    let simulated = Arc::new(SimulatedDisplay::new());
    let gate = RevokeGate::new();
    let display = Arc::new(DisplayHandle::new(simulated.clone(), gate.token()));

    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();
    let stdout = BufferSink::new();
    let spec = LaunchSpec::new("guest-views")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()))
        .with_display(display);

    let proc = system
        .launch(waos_test_programs::VIEWS_GUEST, spec)
        .await
        .unwrap();

    let ctrl = simulated.wait_for_views(1).await.remove(0);
    ctrl.wait_frame_requests(1).await;
    assert_eq!(ctrl.cursor(), "pointer");
    assert_eq!(ctrl.window_snapshot().unwrap().title, "Hello WaOS");

    // Deliver a frame, a pointer click, and a close request.
    ctrl.send_event(ViewEvent::Frame { timestamp_ns: 42 });
    ctrl.wait_presents(1).await;

    ctrl.send_event(ViewEvent::Pointer(PointerEvent {
        phase: PointerPhase::Down,
        device_kind: PointerDeviceKind::Mouse,
        pointer_id: 1,
        x: 120.0,
        y: 80.0,
        buttons: 1,
        scroll_dx: 0.0,
        scroll_dy: 0.0,
        pan_dx: 0.0,
        pan_dy: 0.0,
        scale: 1.0,
        rotation: 0.0,
        timestamp_ns: 100,
    }));
    ctrl.send_event(ViewEvent::CloseRequested);

    assert_eq!(proc.wait().await, ExitStatus::Exited(0));

    let out = stdout.text();
    assert!(out.contains("SCREENS:1\n"), "stdout:\n{out}");
    assert!(out.contains("VIEW:1:1280x960\n"), "stdout:\n{out}");
    assert!(out.contains("FRAME:42\n"), "stdout:\n{out}");
    assert!(
        out.contains("POINTER:PointerPhase::Down:120,80\n"),
        "stdout:\n{out}"
    );
    assert!(out.contains("CLOSED\n"), "stdout:\n{out}");

    let win = ctrl.window_snapshot().unwrap();
    assert_eq!(win.title, "Clicked 120,80");
    assert!(win.closed);
}

#[tokio::test]
async fn revoking_display_gate_immediately_unblocks_guest_event_loop() {
    let simulated = Arc::new(SimulatedDisplay::new());
    let gate = RevokeGate::new();
    let display = Arc::new(DisplayHandle::new(simulated.clone(), gate.token()));

    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();
    let stdout = BufferSink::new();
    let spec = LaunchSpec::new("guest-views")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()))
        .with_display(display);

    let proc = system
        .launch(waos_test_programs::VIEWS_GUEST, spec)
        .await
        .unwrap();

    let ctrl = simulated.wait_for_views(1).await.remove(0);
    ctrl.wait_frame_requests(1).await;

    // Revoke while guest is parked reading `view.events()`.
    gate.revoke();

    assert_eq!(proc.wait().await, ExitStatus::Exited(0));
    assert!(
        stdout.text().contains("STREAM_ENDED\n"),
        "stdout:\n{}",
        stdout.text()
    );
}

struct PerAppSimDisplays {
    displays: Mutex<HashMap<String, Arc<SimulatedDisplay>>>,
    closed_apps: Mutex<Vec<String>>,
}

impl PerAppSimDisplays {
    fn new() -> Self {
        Self {
            displays: Mutex::new(HashMap::new()),
            closed_apps: Mutex::new(Vec::new()),
        }
    }

    fn display(&self, app_id: &str) -> Arc<SimulatedDisplay> {
        self.displays
            .lock()
            .unwrap()
            .entry(app_id.to_owned())
            .or_insert_with(|| Arc::new(SimulatedDisplay::new()))
            .clone()
    }
}

impl DisplayFactory for PerAppSimDisplays {
    fn display_for(&self, app_id: &str) -> Arc<dyn Display> {
        self.display(app_id)
    }
}

impl WindowManager for PerAppSimDisplays {
    fn windows(&self) -> Vec<ManagedWindow> {
        Vec::new()
    }

    fn focus(&self, _view_id: ViewId) {}

    fn close(&self, _view_id: ViewId) {}

    fn close_app_windows(&self, app_id: &str) {
        self.closed_apps.lock().unwrap().push(app_id.to_owned());
    }
}

#[tokio::test]
async fn app_manager_isolates_displays_per_app_and_cleans_up_on_exit() {
    let hub = Arc::new(PerAppSimDisplays::new());
    let system = Arc::new(
        System::builder(tokio::runtime::Handle::current())
            .with_display_factory(hub.clone())
            .build()
            .unwrap(),
    );
    let manager = AppManager::new(system, AppCatalog::in_memory()).with_windows(hub.clone());

    for (id, name) in [("app-a", "App A"), ("app-b", "App B")] {
        manager
            .register(
                AppEntry::local_wasm(id, name, waos_test_programs::VIEWS_GUEST)
                    .with_capabilities([CAP_VIEWS_DISPLAY]),
            )
            .unwrap();
    }

    let session_a = manager.launch("app-a").await.unwrap();
    let session_b = manager.launch("app-b").await.unwrap();
    assert!(manager.is_running("app-a"));
    assert!(manager.is_running("app-b"));

    // Each app only sees its own isolated `SimulatedDisplay` view.
    let disp_a = hub.display("app-a");
    let disp_b = hub.display("app-b");
    let ctrl_a = disp_a.wait_for_views(1).await.remove(0);
    let ctrl_b = disp_b.wait_for_views(1).await.remove(0);
    assert_eq!(disp_a.views().len(), 1);
    assert_eq!(disp_b.views().len(), 1);

    // Re-launching an already running app returns the exact same session.
    let same_a = manager.focus_or_launch("app-a").await.unwrap();
    assert!(Arc::ptr_eq(&session_a, &same_a));

    // Close app-a gracefully: AppManager clears its session and closes its windows, while app-b stays up.
    let mut changes = manager.subscribe_changes();
    ctrl_a.send_event(ViewEvent::CloseRequested);
    assert_eq!(session_a.wait().await, ExitStatus::Exited(0));
    changes.changed().await.unwrap();

    assert!(!manager.is_running("app-a"));
    assert!(manager.is_running("app-b"));
    assert!(
        hub.closed_apps
            .lock()
            .unwrap()
            .contains(&"app-a".to_owned())
    );

    // Stop app-b forcibly and verify both apps are now stopped.
    assert!(manager.stop("app-b"));
    assert_eq!(session_b.wait().await, ExitStatus::Killed);
    assert!(
        manager
            .apps()
            .iter()
            .all(|s| s.state == AppRunState::Stopped)
    );
    let _ = ctrl_b;
}
