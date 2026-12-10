//! Deterministic headless E2E tests for `waos:views/display@0.1.0` backed by `SimulatedDisplay`:
//! - Process without `/svc/views.display` cannot access screens or open views.
//! - Process with `DisplayHandle` opens a view, handles frame/pointer/close events, updates window
//!   title and cursor.
//! - Live `RevokeGate` revocation terminates an active guest's `next_event()` loop immediately.

use std::io;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_views::{DisplayHandle, PointerEvent, PointerPhase, SimulatedDisplay, ViewEvent};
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

    let ctrl = simulated.wait_for_view(0).await;
    ctrl.wait_frame_requests(1).await;
    assert_eq!(ctrl.cursor(), "pointer");
    assert_eq!(ctrl.window_snapshot().unwrap().title, "Hello WaOS");

    // Deliver a frame, a pointer click, and a close request.
    ctrl.push_event(ViewEvent::Frame { timestamp_ns: 42 });
    ctrl.wait_presents(1).await;

    ctrl.push_event(ViewEvent::Pointer(PointerEvent {
        phase: PointerPhase::Down,
        pointer_id: 1,
        x: 120.0,
        y: 80.0,
        buttons: 1,
        scroll_dx: 0.0,
        scroll_dy: 0.0,
        timestamp_ns: 100,
    }));
    ctrl.push_event(ViewEvent::CloseRequested);

    assert_eq!(proc.wait().await, ExitStatus::Exited(0));

    let out = stdout.text();
    assert!(out.contains("SCREENS:1\n"), "stdout:\n{out}");
    assert!(out.contains("VIEW:1:1280x960\n"), "stdout:\n{out}");
    assert!(out.contains("FRAME:42\n"), "stdout:\n{out}");
    assert!(out.contains("POINTER:down:120,80\n"), "stdout:\n{out}");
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

    let ctrl = simulated.wait_for_view(0).await;
    ctrl.wait_frame_requests(1).await;

    // Revoke while guest is parked in `next_event()`.
    gate.revoke();

    assert_eq!(proc.wait().await, ExitStatus::Exited(0));
    assert!(
        stdout.text().contains("ERR:view capability revoked\n"),
        "stdout:\n{}",
        stdout.text()
    );
}
