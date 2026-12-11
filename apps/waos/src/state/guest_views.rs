//! Reactive `Entity<GuestViews>` owning the lifecycle of guest views inside `waft::Shell`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use waft::{
    App, CompositionLayer, Context, Entity, FrameCallback, SchedulerBinding, ViewFocusEvent,
    ViewId as WaftViewId, ViewRef, WidgetsBinding, WidgetsBindingObserver,
};
use waft_embedder::{RequestId as WaftRequestId, ViewError as WaftViewError, ViewFocusState};
use waft_services::{SystemMouseCursor, SystemMouseCursors};
use waos_cap_views::{
    RequestId, View, ViewConfig, ViewError, ViewEvent, ViewId, ViewMetrics, Window,
};
use wgpu_core::global::Global;

use crate::host::{
    CompositionSurfaceTarget, GuestViewCmd, MainThread, TextInputCmd, WaftDisplayHub, WaftView,
    WaftWindow, WindowCaches, from_waft_metrics, from_waft_rect, snapshot_screens,
    to_waft_window_config,
};

/// Snapshot handed to `ui::program_canvas::ProgramCanvas` for one live guest view.
#[derive(Clone)]
pub struct GuestViewHandle {
    pub view_id: WaftViewId,
    pub layer: Arc<dyn CompositionLayer>,
    pub cursor: SystemMouseCursor,
    pub events_tx: mpsc::UnboundedSender<ViewEvent>,
    pub metrics: Arc<Mutex<ViewMetrics>>,
    pub text_input_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<TextInputCmd>>>>,
}

struct PendingGuestView {
    app_id: String,
    request_id: RequestId,
    title: String,
    initial_data: Option<String>,
    visible: bool,
    layer: Arc<dyn CompositionLayer>,
    surface: Option<Arc<CompositionSurfaceTarget>>,
}

struct ActiveGuestView {
    app_id: String,
    layer: Arc<dyn CompositionLayer>,
    cursor: SystemMouseCursor,
    events_tx: mpsc::UnboundedSender<ViewEvent>,
    text_input_tx: mpsc::UnboundedSender<TextInputCmd>,
    text_input_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<TextInputCmd>>>>,
    metrics: Arc<Mutex<ViewMetrics>>,
    window_caches: WindowCaches,
    frame_scheduled: Arc<AtomicBool>,
}

/// Waft entity tracking all pending and active guest views and driving `ProgramCanvas` rebuilds.
pub struct GuestViews {
    gpu_instance: Arc<Global>,
    main: MainThread,
    hub: Arc<WaftDisplayHub>,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    pending: HashMap<WaftRequestId, PendingGuestView>,
    active: HashMap<WaftViewId, ActiveGuestView>,
}

impl GuestViews {
    /// Creates `Entity<GuestViews>`, registers its `WidgetsBindingObserver`, and starts its
    /// `app.spawn` loop consuming [`GuestViewCmd`].
    pub fn start(
        app: &mut App,
        gpu_instance: Arc<Global>,
        main: MainThread,
        hub: Arc<WaftDisplayHub>,
        view_tx: mpsc::UnboundedSender<GuestViewCmd>,
        mut view_rx: mpsc::UnboundedReceiver<GuestViewCmd>,
    ) -> Entity<Self> {
        let entity = app.new_entity(|_cx| Self {
            gpu_instance,
            main,
            hub: hub.clone(),
            view_tx,
            pending: HashMap::new(),
            active: HashMap::new(),
        });

        let observer = Rc::new(GuestViewsObserver {
            guest_views: entity.clone(),
            hub,
        });
        WidgetsBinding::instance(app).add_observer(app, observer);

        let loop_entity = entity.clone();
        app.spawn(async move |cx| {
            while let Some(cmd) = view_rx.recv().await {
                cx.update(|app| {
                    loop_entity.update(app, |views, cx| views.handle_cmd(cmd, cx));
                });
            }
        });

        entity
    }

    /// Returns the canvas handle for `view_id` if it belongs to a WaOS guest app.
    pub fn canvas(&self, view_id: WaftViewId) -> Option<GuestViewHandle> {
        let v = self.active.get(&view_id)?;
        Some(GuestViewHandle {
            view_id,
            layer: v.layer.clone(),
            cursor: v.cursor,
            events_tx: v.events_tx.clone(),
            metrics: v.metrics.clone(),
            text_input_rx: v.text_input_rx.clone(),
        })
    }

    pub fn is_guest_view(&self, view_id: WaftViewId) -> bool {
        self.active.contains_key(&view_id)
    }

    fn handle_cmd(&mut self, cmd: GuestViewCmd, cx: &mut Context<Self>) {
        match cmd {
            GuestViewCmd::RequestView {
                app_id,
                request_id,
                config,
            } => self.request_view(app_id, request_id, config, cx),
            GuestViewCmd::RequestFrame(id) => self.schedule_guest_frame(id, cx),
            GuestViewCmd::SetCursor(id, cursor) => self.set_cursor(id, cursor, cx),
            GuestViewCmd::TextInput(id, cmd) => {
                if let Some(tracked) = self.active.get(&id) {
                    let _ = tracked.text_input_tx.send(cmd);
                }
            }
            GuestViewCmd::CloseAppWindows(app_id) => self.close_app_windows(&app_id, cx),
        }
    }

    fn request_view(
        &mut self,
        app_id: String,
        request_id: RequestId,
        config: ViewConfig,
        cx: &mut Context<Self>,
    ) {
        let platform = cx.platform();
        let Some(compositor) = platform.compositor() else {
            self.hub.state_for(&app_id).fail_request(
                request_id,
                ViewError::Failed("host platform does not expose a compositor".to_owned()),
            );
            return;
        };

        let layer = compositor.make_layer(false);
        let surface = platform
            .gpu(None)
            .and_then(|gpu| gpu.hardware_buffer_allocator())
            .map(|allocator| {
                Arc::new(CompositionSurfaceTarget::new(
                    self.gpu_instance.clone(),
                    layer.clone(),
                    allocator,
                ))
            });

        let visible = config.window.as_ref().is_none_or(|w| w.visible);
        let title = config
            .window
            .as_ref()
            .map(|w| w.title.clone())
            .unwrap_or_default();
        let waft_cfg = to_waft_window_config(config.window);
        let initial_data = config.initial_data;

        match platform.request_view(waft_cfg, initial_data.clone()) {
            Ok(waft_req) => {
                self.pending.insert(
                    waft_req,
                    PendingGuestView {
                        app_id,
                        request_id,
                        title,
                        initial_data,
                        visible,
                        layer,
                        surface,
                    },
                );
            }
            Err(err) => {
                self.hub
                    .state_for(&app_id)
                    .fail_request(request_id, ViewError::Failed(err.to_string()));
            }
        }
    }

    fn on_view_added(&mut self, waft_view: &ViewRef, cx: &mut Context<Self>) {
        let Some(pending) = waft_view
            .request_id()
            .and_then(|req| self.pending.remove(&req))
        else {
            return;
        };

        let id = waft_view.id();
        let metrics = Arc::new(Mutex::new(from_waft_metrics(waft_view.metrics())));
        let window_caches = snapshot_window_caches(waft_view);
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (text_input_tx, text_input_rx) = mpsc::unbounded_channel();
        let window: Option<Arc<dyn Window>> = waft_view.window().map(|_| {
            Arc::new(WaftWindow::new(
                id,
                self.main.clone(),
                self.hub.clone(),
                window_caches.clone(),
            )) as Arc<dyn Window>
        });

        self.active.insert(
            id,
            ActiveGuestView {
                app_id: pending.app_id.clone(),
                layer: pending.layer,
                cursor: SystemMouseCursors::BASIC,
                events_tx,
                text_input_tx,
                text_input_rx: Arc::new(Mutex::new(Some(text_input_rx))),
                metrics: metrics.clone(),
                window_caches,
                frame_scheduled: Arc::new(AtomicBool::new(false)),
            },
        );
        self.hub
            .register_window(id, pending.app_id.clone(), pending.title, pending.visible);

        let view: Arc<dyn View> = Arc::new(WaftView::new(
            id,
            pending.request_id,
            pending.initial_data,
            metrics,
            pending.surface,
            window,
            events_rx,
            self.view_tx.clone(),
        ));
        self.hub.state_for(&pending.app_id).add_view(view);
        cx.notify();
    }

    fn on_view_request_failed(&mut self, request: WaftRequestId, error: &WaftViewError) {
        if let Some(pending) = self.pending.remove(&request) {
            self.hub
                .state_for(&pending.app_id)
                .fail_request(pending.request_id, ViewError::Failed(error.to_string()));
        }
    }

    fn on_view_removed(&mut self, id: WaftViewId, cx: &mut Context<Self>) {
        if let Some(removed) = self.active.remove(&id) {
            self.hub.unregister_window(id);
            self.hub
                .state_for(&removed.app_id)
                .remove_view(ViewId::new(id.0));
            cx.notify();
        }
    }

    fn on_metrics_changed(&mut self, app: &App) {
        let platform = app.platform();
        for (&id, tracked) in &self.active {
            let Some(waft_view) = platform.view(id) else {
                continue;
            };
            let next_metrics = from_waft_metrics(waft_view.metrics());
            let metrics_changed = {
                let mut guard = tracked.metrics.lock().unwrap_or_else(|p| p.into_inner());
                let changed = *guard != next_metrics;
                *guard = next_metrics;
                changed
            };
            if metrics_changed {
                let _ = tracked.events_tx.send(ViewEvent::Metrics(next_metrics));
            }
            if refresh_window_caches(&waft_view, &tracked.window_caches) {
                let _ = tracked.events_tx.send(ViewEvent::WindowChanged);
            }
        }
    }

    fn on_view_close_requested(&self, id: WaftViewId) -> bool {
        let Some(tracked) = self.active.get(&id) else {
            return false;
        };
        let _ = tracked.events_tx.send(ViewEvent::CloseRequested);
        true
    }

    fn schedule_guest_frame(&self, id: WaftViewId, cx: &mut Context<Self>) {
        let Some(tracked) = self.active.get(&id) else {
            return;
        };
        if tracked
            .frame_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let tx = tracked.events_tx.clone();
        let flag = tracked.frame_scheduled.clone();
        SchedulerBinding::schedule_frame_callback(
            cx,
            FrameCallback::new(move |_app, ts| {
                flag.store(false, Ordering::Release);
                let _ = tx.send(ViewEvent::Frame {
                    timestamp_ns: ts.as_nanos() as u64,
                });
            }),
            Some(id),
            false,
            true,
        );
    }

    fn set_cursor(&mut self, id: WaftViewId, cursor: SystemMouseCursor, cx: &mut Context<Self>) {
        if let Some(tracked) = self.active.get_mut(&id)
            && tracked.cursor != cursor
        {
            tracked.cursor = cursor;
            cx.notify();
        }
    }

    fn close_app_windows(&self, app_id: &str, app: &App) {
        let platform = app.platform();
        let ids: Vec<WaftViewId> = self
            .active
            .iter()
            .filter_map(|(&id, tracked)| (tracked.app_id == app_id).then_some(id))
            .collect();
        for id in ids {
            if let Some(w) = platform.view(id).and_then(|v| v.window()) {
                w.close();
            }
        }
    }
}

struct GuestViewsObserver {
    guest_views: Entity<GuestViews>,
    hub: Arc<WaftDisplayHub>,
}

impl WidgetsBindingObserver for GuestViewsObserver {
    fn did_add_view(&self, app: &mut App, view: &ViewRef) {
        self.guest_views
            .update(app, |views, cx| views.on_view_added(view, cx));
    }

    fn did_remove_view(&self, app: &mut App, view: WaftViewId) {
        self.guest_views
            .update(app, |views, cx| views.on_view_removed(view, cx));
    }

    fn did_fail_view_request(&self, app: &mut App, request: WaftRequestId, error: &WaftViewError) {
        self.guest_views
            .update(app, |views, _| views.on_view_request_failed(request, error));
    }

    fn did_change_metrics(&self, app: &mut App) {
        self.hub
            .screens_state()
            .update(snapshot_screens(&app.platform()));
        self.guest_views
            .update(app, |views, cx| views.on_metrics_changed(cx));
    }

    fn did_change_view_focus(&self, _app: &mut App, event: ViewFocusEvent) {
        self.hub
            .set_window_focus(event.view_id, event.state == ViewFocusState::Focused);
    }

    fn did_request_view_close(&self, app: &mut App, view: WaftViewId) -> bool {
        self.guest_views.read(app).on_view_close_requested(view)
    }
}

fn snapshot_window_caches(waft_view: &ViewRef) -> WindowCaches {
    match waft_view.window() {
        Some(w) => WindowCaches::new(
            from_waft_rect(w.frame()),
            w.is_maximized(),
            w.is_fullscreen(),
        ),
        None => WindowCaches::new(Default::default(), false, false),
    }
}

fn refresh_window_caches(waft_view: &ViewRef, caches: &WindowCaches) -> bool {
    let Some(w) = waft_view.window() else {
        return false;
    };
    let next_frame = from_waft_rect(w.frame());
    let next_max = w.is_maximized();
    let next_full = w.is_fullscreen();
    let prev_frame = *caches.frame.lock().unwrap_or_else(|p| p.into_inner());
    let changed = prev_frame != next_frame
        || caches.maximized.load(Ordering::Acquire) != next_max
        || caches.fullscreen.load(Ordering::Acquire) != next_full;
    if changed {
        caches.update(next_frame, next_max, next_full);
    }
    changed
}
