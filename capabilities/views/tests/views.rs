use std::sync::Arc;

use waos_cap_views::{
    DisplayHandle, PointerEvent, PointerPhase, SimulatedDisplay, Size, ViewConfig, ViewError,
    ViewEvent, ViewMetrics, WindowConfig,
};
use waos_kernel::RevokeGate;

#[tokio::test]
async fn simulated_display_handles_views_events_window_and_revocation() {
    let simulated = Arc::new(SimulatedDisplay::new());
    let gate = RevokeGate::new();
    let display = DisplayHandle::new(simulated.clone(), gate.token());

    let rev0 = display.screens_revision().unwrap();
    assert_eq!(display.screens().unwrap().len(), 1);

    let view = display
        .request_view(ViewConfig {
            window: Some(WindowConfig {
                title: "Initial".to_owned(),
                size: Some(Size {
                    width: 640.0,
                    height: 480.0,
                }),
                ..Default::default()
            }),
            initial_data: Some("hello".to_owned()),
        })
        .await
        .unwrap();

    let ctrl = simulated.wait_for_view(0).await;
    assert_eq!(ctrl.id(), view.id());
    assert_eq!(ctrl.initial_data().as_deref(), Some("hello"));
    assert_eq!(
        view.metrics().unwrap(),
        ViewMetrics {
            width: 1280,
            height: 960,
            scale: 2.0,
        }
    );

    let window = view.window().unwrap().expect("desktop window");
    window.set_title("Renamed").unwrap();
    view.set_cursor("pointer").unwrap();
    view.request_frame().unwrap();
    view.present().unwrap();

    assert_eq!(ctrl.cursor(), "pointer");
    assert_eq!(ctrl.frame_requests(), 1);
    assert_eq!(ctrl.present_count(), 1);
    assert_eq!(ctrl.window_snapshot().unwrap().title, "Renamed");

    // Push pointer & frame events and read them back in order.
    let ptr = PointerEvent {
        phase: PointerPhase::Down,
        pointer_id: 1,
        x: 10.0,
        y: 20.0,
        buttons: 1,
        scroll_dx: 0.0,
        scroll_dy: 0.0,
        timestamp_ns: 100,
    };
    ctrl.push_event(ViewEvent::Pointer(ptr));
    ctrl.push_event(ViewEvent::Frame { timestamp_ns: 200 });

    assert_eq!(
        view.next_event().await.unwrap(),
        Some(ViewEvent::Pointer(ptr))
    );
    assert_eq!(
        view.next_event().await.unwrap(),
        Some(ViewEvent::Frame { timestamp_ns: 200 })
    );

    // Updating screens bumps revision.
    simulated.set_screens(vec![]);
    let rev1 = display.wait_screens_change(rev0).await.unwrap();
    assert!(rev1 > rev0);
    assert!(display.screens().unwrap().is_empty());

    // Live revocation immediately wakes a parked `next_event()` and blocks window/view calls.
    let parked = view.clone();
    let waiter = tokio::spawn(async move { parked.next_event().await });
    tokio::task::yield_now().await;
    gate.revoke();

    assert_eq!(waiter.await.unwrap(), Err(ViewError::Revoked));
    assert_eq!(view.present(), Err(ViewError::Revoked));
    assert_eq!(window.set_title("Blocked"), Err(ViewError::Revoked));
}
