use std::sync::Arc;

use waos_cap_views::{
    DisplayHandle, Insets, PointerDeviceKind, PointerEvent, PointerPhase, SimulatedDisplay, Size,
    ViewChangeHandle, ViewConfig, ViewError, ViewEvent, ViewMetrics, WindowConfig,
};
use waos_kernel::RevokeGate;

#[tokio::test]
async fn simulated_display_handles_views_events_window_and_revocation() {
    let simulated = Arc::new(SimulatedDisplay::new());
    let gate = RevokeGate::new();
    let display = DisplayHandle::new(simulated.clone(), gate.token());

    let mut screen_changes = display.subscribe_screen_changes().unwrap();
    assert_eq!(display.screens().unwrap().len(), 1);

    let mut changes = display.subscribe_view_changes().unwrap();

    let req_id = display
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
        .unwrap();

    let view = match changes.next().await {
        Some(ViewChangeHandle::Added(view)) => view,
        _ => panic!("expected ViewChangeHandle::Added"),
    };
    assert_eq!(view.request_id(), req_id);
    assert_eq!(view.initial_data().as_deref(), Some("hello"));

    let controls = simulated.wait_for_views(1).await;
    let ctrl = &controls[0];
    assert_eq!(ctrl.id(), view.id());
    assert_eq!(ctrl.request_id(), req_id);
    assert_eq!(
        view.metrics().unwrap(),
        ViewMetrics {
            width: 1280,
            height: 960,
            scale: 2.0,
            padding: Insets::default(),
            view_insets: Insets::default(),
        }
    );

    let window = view.window().unwrap().expect("desktop window");
    window.set_title("Renamed").unwrap();
    view.set_cursor("pointer").unwrap();
    assert!(!ctrl.handles_back());
    view.set_handles_back(true).unwrap();
    assert!(ctrl.handles_back());
    view.request_frame().unwrap();
    view.present().unwrap();

    assert_eq!(ctrl.cursor(), "pointer");
    assert_eq!(ctrl.frame_requests(), 1);
    assert_eq!(ctrl.presents(), 1);
    assert_eq!(ctrl.window_snapshot().unwrap().title, "Renamed");

    // Push pointer & frame events and read them back in order.
    let mut events = view.take_events().unwrap().expect("single event stream");
    assert!(view.take_events().unwrap().is_none());

    let ptr = PointerEvent {
        phase: PointerPhase::Down,
        device_kind: PointerDeviceKind::Mouse,
        pointer_id: 1,
        x: 10.0,
        y: 20.0,
        buttons: 1,
        scroll_dx: 0.0,
        scroll_dy: 0.0,
        pan_dx: 0.0,
        pan_dy: 0.0,
        scale: 1.0,
        rotation: 0.0,
        timestamp_ns: 100,
    };
    ctrl.send_event(ViewEvent::Pointer(ptr));
    ctrl.send_event(ViewEvent::Frame { timestamp_ns: 200 });
    ctrl.send_event(ViewEvent::PopRoute);

    assert!(matches!(events.next().await, Some(ViewEvent::Pointer(p)) if p == ptr));
    assert!(matches!(
        events.next().await,
        Some(ViewEvent::Frame { timestamp_ns: 200 })
    ));
    assert!(matches!(events.next().await, Some(ViewEvent::PopRoute)));

    // Updating screens notifies `ScreenChangesStream` (coalescing multiple rapid updates).
    simulated.set_screens(vec![]);
    assert_eq!(screen_changes.next().await, Some(()));
    assert!(display.screens().unwrap().is_empty());

    // Live revocation immediately ends parked event, view-change, and screen-change streams.
    let events_waiter = tokio::spawn(async move { events.next().await });
    let changes_waiter = tokio::spawn(async move { changes.next().await });
    let screens_waiter = tokio::spawn(async move { screen_changes.next().await });
    tokio::task::yield_now().await;
    gate.revoke();

    assert!(events_waiter.await.unwrap().is_none());
    assert!(changes_waiter.await.unwrap().is_none());
    assert_eq!(screens_waiter.await.unwrap(), None);
    assert_eq!(view.present(), Err(ViewError::Revoked));
    assert_eq!(window.set_title("Blocked"), Err(ViewError::Revoked));
}
