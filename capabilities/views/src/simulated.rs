//! Deterministic in-memory `Display` / `View` / `Window` implementation for headless tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, mpsc, watch};

use crate::{
    Display, Insets, Point, Rect, RequestId, ScreenId, ScreenInfo, Size, View, ViewChange,
    ViewConfig, ViewError, ViewEvent, ViewEventReceiver, ViewEventSender, ViewId, ViewMetrics,
    Window, view_event_channel,
};

#[derive(Clone, Debug, PartialEq)]
pub struct SimulatedWindowSnapshot {
    pub title: String,
    pub frame: Rect,
    pub min_size: Option<Size>,
    pub max_size: Option<Size>,
    pub visible: bool,
    pub closed: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    pub fullscreen_screen: Option<ScreenId>,
    pub drag_count: u64,
    pub activate_count: u64,
}

struct SimulatedWindowState {
    snapshot: SimulatedWindowSnapshot,
}

struct SimulatedWindow {
    state: Mutex<SimulatedWindowState>,
    view_state: Arc<SimulatedViewInner>,
}

impl Window for SimulatedWindow {
    fn frame(&self) -> Rect {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .frame
    }

    fn set_frame(&self, frame: Rect) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .frame = frame;
    }

    fn set_title(&self, title: &str) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .title = title.to_owned();
    }

    fn set_min_size(&self, size: Option<Size>) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .min_size = size;
    }

    fn set_max_size(&self, size: Option<Size>) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .max_size = size;
    }

    fn show(&self) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .visible = true;
    }

    fn hide(&self) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .visible = false;
    }

    fn close(&self) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .closed = true;
        self.view_state.close();
    }

    fn drag(&self) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .drag_count += 1;
    }

    fn is_maximized(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .maximized
    }

    fn set_maximized(&self, maximized: bool) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .maximized = maximized;
    }

    fn set_minimized(&self, minimized: bool) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .minimized = minimized;
    }

    fn is_fullscreen(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .fullscreen
    }

    fn set_fullscreen(&self, fullscreen: bool, screen: Option<ScreenId>) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.snapshot.fullscreen = fullscreen;
        st.snapshot.fullscreen_screen = if fullscreen { screen } else { None };
    }

    fn activate(&self) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot
            .activate_count += 1;
    }
}

struct SimulatedViewInner {
    id: ViewId,
    request_id: RequestId,
    initial_data: Option<String>,
    metrics: Mutex<ViewMetrics>,
    cursor: Mutex<String>,
    handles_back: AtomicBool,
    frame_requests: AtomicU64,
    frame_notify: Notify,
    presents: AtomicU64,
    present_notify: Notify,
    tx: Mutex<Option<ViewEventSender>>,
    rx: Mutex<Option<ViewEventReceiver>>,
    display: Arc<SimulatedDisplayState>,
}

impl SimulatedViewInner {
    fn close(&self) {
        let dropped = self.tx.lock().unwrap_or_else(|p| p.into_inner()).take();
        if dropped.is_some() {
            self.display.remove_view(self.id);
        }
    }
}

struct SimulatedView {
    inner: Arc<SimulatedViewInner>,
    window: Option<Arc<SimulatedWindow>>,
}

impl View for SimulatedView {
    fn id(&self) -> ViewId {
        self.inner.id
    }

    fn request_id(&self) -> RequestId {
        self.inner.request_id
    }

    fn initial_data(&self) -> Option<String> {
        self.inner.initial_data.clone()
    }

    fn metrics(&self) -> ViewMetrics {
        *self.inner.metrics.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn window(&self) -> Option<Arc<dyn Window>> {
        self.window.clone().map(|w| w as Arc<dyn Window>)
    }

    fn request_frame(&self) {
        self.inner.frame_requests.fetch_add(1, Ordering::AcqRel);
        self.inner.frame_notify.notify_waiters();
    }

    fn present(&self) {
        self.inner.presents.fetch_add(1, Ordering::AcqRel);
        self.inner.present_notify.notify_waiters();
    }

    fn set_cursor(&self, cursor: &str) {
        *self.inner.cursor.lock().unwrap_or_else(|p| p.into_inner()) = cursor.to_owned();
    }

    fn set_handles_back(&self, handles: bool) {
        self.inner.handles_back.store(handles, Ordering::Release);
    }

    fn take_events(&self) -> Option<ViewEventReceiver> {
        self.inner
            .rx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }
}

/// Test-side handle for inspecting and driving a `SimulatedView`.
#[derive(Clone)]
pub struct SimulatedViewControl {
    inner: Arc<SimulatedViewInner>,
    window: Option<Arc<SimulatedWindow>>,
}

impl SimulatedViewControl {
    pub fn id(&self) -> ViewId {
        self.inner.id
    }

    pub fn request_id(&self) -> RequestId {
        self.inner.request_id
    }

    pub fn send_event(&self, event: ViewEvent) -> bool {
        if let ViewEvent::Metrics(m) = event {
            *self.inner.metrics.lock().unwrap_or_else(|p| p.into_inner()) = m;
        }
        let guard = self.inner.tx.lock().unwrap_or_else(|p| p.into_inner());
        guard.as_ref().is_some_and(|tx| tx.send(event).is_ok())
    }

    pub fn close(&self) {
        self.inner.close();
    }

    pub fn frame_requests(&self) -> u64 {
        self.inner.frame_requests.load(Ordering::Acquire)
    }

    pub async fn wait_frame_requests(&self, count: u64) {
        loop {
            let notified = self.inner.frame_notify.notified();
            if self.frame_requests() >= count {
                return;
            }
            notified.await;
        }
    }

    pub fn presents(&self) -> u64 {
        self.inner.presents.load(Ordering::Acquire)
    }

    pub async fn wait_presents(&self, count: u64) {
        loop {
            let notified = self.inner.present_notify.notified();
            if self.presents() >= count {
                return;
            }
            notified.await;
        }
    }

    pub fn cursor(&self) -> String {
        self.inner
            .cursor
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn handles_back(&self) -> bool {
        self.inner.handles_back.load(Ordering::Acquire)
    }

    pub fn window_snapshot(&self) -> Option<SimulatedWindowSnapshot> {
        self.window.as_ref().map(|w| {
            w.state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .snapshot
                .clone()
        })
    }
}

struct SimulatedDisplayState {
    next_view_id: AtomicU64,
    next_request_id: AtomicU64,
    screens: Mutex<Vec<ScreenInfo>>,
    screens_tx: watch::Sender<u64>,
    views: Mutex<HashMap<ViewId, (Arc<SimulatedView>, SimulatedViewControl)>>,
    view_order: Mutex<Vec<ViewId>>,
    view_notify: Notify,
    change_subscribers: Mutex<Vec<mpsc::UnboundedSender<ViewChange>>>,
}

impl SimulatedDisplayState {
    fn emit_change(&self, make: impl Fn() -> ViewChange) {
        let mut subs = self
            .change_subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        subs.retain(|tx| tx.send(make()).is_ok());
    }

    fn remove_view(&self, id: ViewId) {
        self.views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        self.view_order
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|&v| v != id);
        self.emit_change(|| ViewChange::Removed(id));
    }
}

/// Deterministic in-memory `Display` for headless unit and E2E tests.
pub struct SimulatedDisplay {
    state: Arc<SimulatedDisplayState>,
}

impl Default for SimulatedDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedDisplay {
    pub fn new() -> Self {
        let default_screen = ScreenInfo {
            id: ScreenId::new(1),
            name: "Simulated Display".to_owned(),
            physical_width: 2560,
            physical_height: 1600,
            scale: 2.0,
            refresh_rate_mhz: 60_000,
            frame: Rect {
                origin: Point { x: 0.0, y: 0.0 },
                size: Size {
                    width: 1280.0,
                    height: 800.0,
                },
            },
            visible_frame: Rect {
                origin: Point { x: 0.0, y: 25.0 },
                size: Size {
                    width: 1280.0,
                    height: 775.0,
                },
            },
        };
        Self {
            state: Arc::new(SimulatedDisplayState {
                next_view_id: AtomicU64::new(1),
                next_request_id: AtomicU64::new(1),
                screens: Mutex::new(vec![default_screen]),
                screens_tx: watch::Sender::new(0),
                views: Mutex::new(HashMap::new()),
                view_order: Mutex::new(Vec::new()),
                view_notify: Notify::new(),
                change_subscribers: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn set_screens(&self, screens: Vec<ScreenInfo>) {
        *self.state.screens.lock().unwrap_or_else(|p| p.into_inner()) = screens;
        self.state.screens_tx.send_modify(|rev| *rev += 1);
    }

    pub fn view_controls(&self) -> Vec<SimulatedViewControl> {
        let order = self
            .state
            .view_order
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let views = self.state.views.lock().unwrap_or_else(|p| p.into_inner());
        order
            .into_iter()
            .filter_map(|id| views.get(&id).map(|(_, ctrl)| ctrl.clone()))
            .collect()
    }

    /// Waits until at least `count` views have been opened on this display.
    pub async fn wait_for_views(&self, count: usize) -> Vec<SimulatedViewControl> {
        loop {
            let notified = self.state.view_notify.notified();
            let controls = self.view_controls();
            if controls.len() >= count {
                return controls;
            }
            notified.await;
        }
    }
}

impl Display for SimulatedDisplay {
    fn request_view(&self, config: ViewConfig) -> Result<RequestId, ViewError> {
        let id = ViewId::new(self.state.next_view_id.fetch_add(1, Ordering::Relaxed));
        let request_id = RequestId::new(self.state.next_request_id.fetch_add(1, Ordering::Relaxed));
        let scale = self
            .state
            .screens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .first()
            .map(|s| s.scale)
            .unwrap_or(1.0);

        let logical_size = config.window.as_ref().and_then(|w| w.size).unwrap_or(Size {
            width: 800.0,
            height: 600.0,
        });
        let origin = config
            .window
            .as_ref()
            .and_then(|w| w.position)
            .unwrap_or(Point { x: 0.0, y: 0.0 });

        let metrics = ViewMetrics {
            width: (logical_size.width * scale).round() as u32,
            height: (logical_size.height * scale).round() as u32,
            scale,
            padding: Insets::default(),
            view_insets: Insets::default(),
        };

        let (tx, rx) = view_event_channel();
        let inner = Arc::new(SimulatedViewInner {
            id,
            request_id,
            initial_data: config.initial_data,
            metrics: Mutex::new(metrics),
            cursor: Mutex::new("default".to_owned()),
            handles_back: AtomicBool::new(false),
            frame_requests: AtomicU64::new(0),
            frame_notify: Notify::new(),
            presents: AtomicU64::new(0),
            present_notify: Notify::new(),
            tx: Mutex::new(Some(tx)),
            rx: Mutex::new(Some(rx)),
            display: self.state.clone(),
        });

        let window = config.window.map(|wc| {
            Arc::new(SimulatedWindow {
                state: Mutex::new(SimulatedWindowState {
                    snapshot: SimulatedWindowSnapshot {
                        title: wc.title,
                        frame: Rect {
                            origin,
                            size: logical_size,
                        },
                        min_size: None,
                        max_size: None,
                        visible: wc.visible,
                        closed: false,
                        maximized: false,
                        minimized: false,
                        fullscreen: false,
                        fullscreen_screen: None,
                        drag_count: 0,
                        activate_count: 0,
                    },
                }),
                view_state: inner.clone(),
            })
        });

        let view = Arc::new(SimulatedView {
            inner: inner.clone(),
            window: window.clone(),
        });
        let control = SimulatedViewControl { inner, window };

        self.state
            .views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, (view.clone(), control));
        self.state
            .view_order
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(id);
        self.state.view_notify.notify_waiters();

        let view_dyn: Arc<dyn View> = view;
        self.state
            .emit_change(|| ViewChange::Added(view_dyn.clone()));
        Ok(request_id)
    }

    fn views(&self) -> Vec<Arc<dyn View>> {
        let order = self
            .state
            .view_order
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let views = self.state.views.lock().unwrap_or_else(|p| p.into_inner());
        order
            .into_iter()
            .filter_map(|id| views.get(&id).map(|(v, _)| v.clone() as Arc<dyn View>))
            .collect()
    }

    fn subscribe_view_changes(&self) -> mpsc::UnboundedReceiver<ViewChange> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state
            .change_subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(tx);
        rx
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.state
            .screens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn subscribe_screen_changes(&self) -> watch::Receiver<u64> {
        self.state.screens_tx.subscribe()
    }
}
