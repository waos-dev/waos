//! Deterministic in-memory `SimulatedDisplay` for headless GUI tests (zero `waft` dependency).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, watch};

use crate::{
    Display, Point, Rect, ScreenId, ScreenInfo, Size, View, ViewConfig, ViewError, ViewEvent,
    ViewId, ViewMetrics, Window,
};

/// Snapshot of a `SimulatedWindow`'s mutable state for test assertions.
#[derive(Clone, Debug, PartialEq)]
pub struct SimulatedWindowSnapshot {
    pub title: String,
    pub frame: Rect,
    pub min_size: Option<Size>,
    pub max_size: Option<Size>,
    pub visible: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    pub closed: bool,
    pub activated_count: u64,
}

/// Test-side controller for a view created on a `SimulatedDisplay`.
#[derive(Clone)]
pub struct SimulatedViewControl {
    state: Arc<SimulatedViewState>,
}

impl SimulatedViewControl {
    pub fn id(&self) -> ViewId {
        self.state.id
    }

    pub fn initial_data(&self) -> Option<String> {
        self.state.initial_data.clone()
    }

    /// Injects a `ViewEvent` into the guest's event stream (updates metrics automatically on `Metrics`).
    pub fn push_event(&self, event: ViewEvent) {
        if let ViewEvent::Metrics(metrics) = event {
            *self.state.metrics.lock().unwrap() = metrics;
        }
        let guard = self.state.events_tx.lock().unwrap();
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(event);
        }
    }

    /// Closes the view's event stream (simulating host closure).
    pub fn close(&self) {
        self.state.events_tx.lock().unwrap().take();
    }

    pub fn frame_requests(&self) -> u64 {
        self.state.frame_requests.load(Ordering::Relaxed)
    }

    pub fn present_count(&self) -> u64 {
        self.state.present_count.load(Ordering::Relaxed)
    }

    pub fn cursor(&self) -> String {
        self.state.cursor.lock().unwrap().clone()
    }

    pub fn window_snapshot(&self) -> Option<SimulatedWindowSnapshot> {
        self.state
            .window
            .as_ref()
            .map(|w| w.state.lock().unwrap().clone())
    }

    /// Waits deterministically until `frame_requests() >= target`.
    pub async fn wait_frame_requests(&self, target: u64) {
        loop {
            let notified = self.state.activity.notified();
            if self.frame_requests() >= target {
                return;
            }
            notified.await;
        }
    }

    /// Waits deterministically until `present_count() >= target`.
    pub async fn wait_presents(&self, target: u64) {
        loop {
            let notified = self.state.activity.notified();
            if self.present_count() >= target {
                return;
            }
            notified.await;
        }
    }
}

/// Deterministic in-memory `Display` implementation.
pub struct SimulatedDisplay {
    next_view_id: AtomicU64,
    screens: Mutex<Vec<ScreenInfo>>,
    screens_rev: watch::Sender<u64>,
    views: Mutex<Vec<SimulatedViewControl>>,
    view_added: Notify,
}

impl SimulatedDisplay {
    pub fn new() -> Self {
        let default_screen = ScreenInfo {
            id: ScreenId::new(1),
            name: "Simulated Display".to_owned(),
            physical_width: 2560,
            physical_height: 1440,
            scale: 2.0,
            refresh_rate_mhz: 60_000,
            frame: Rect {
                origin: Point { x: 0.0, y: 0.0 },
                size: Size {
                    width: 1280.0,
                    height: 720.0,
                },
            },
            visible_frame: Rect {
                origin: Point { x: 0.0, y: 0.0 },
                size: Size {
                    width: 1280.0,
                    height: 720.0,
                },
            },
        };
        Self::with_screens(vec![default_screen])
    }

    pub fn with_screens(screens: Vec<ScreenInfo>) -> Self {
        Self {
            next_view_id: AtomicU64::new(1),
            screens: Mutex::new(screens),
            screens_rev: watch::Sender::new(0),
            views: Mutex::new(Vec::new()),
            view_added: Notify::new(),
        }
    }

    pub fn set_screens(&self, screens: Vec<ScreenInfo>) {
        *self.screens.lock().unwrap() = screens;
        self.screens_rev.send_modify(|r| *r += 1);
    }

    pub fn views(&self) -> Vec<SimulatedViewControl> {
        self.views.lock().unwrap().clone()
    }

    /// Waits deterministically until at least `count` views have been requested.
    pub async fn wait_for_view(&self, index: usize) -> SimulatedViewControl {
        loop {
            let notified = self.view_added.notified();
            if let Some(ctrl) = self.views.lock().unwrap().get(index).cloned() {
                return ctrl;
            }
            notified.await;
        }
    }
}

impl Default for SimulatedDisplay {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Display for SimulatedDisplay {
    async fn request_view(&self, config: ViewConfig) -> Result<Arc<dyn View>, ViewError> {
        let id = ViewId::new(self.next_view_id.fetch_add(1, Ordering::Relaxed));
        let scale = self
            .screens
            .lock()
            .unwrap()
            .first()
            .map_or(1.0, |s| s.scale);

        let (logical_size, origin) = match &config.window {
            Some(w) => (
                w.size.unwrap_or(Size {
                    width: 800.0,
                    height: 600.0,
                }),
                w.position.unwrap_or(Point { x: 0.0, y: 0.0 }),
            ),
            None => (
                Size {
                    width: 800.0,
                    height: 600.0,
                },
                Point { x: 0.0, y: 0.0 },
            ),
        };

        let metrics = ViewMetrics {
            width: (logical_size.width * scale).round() as u32,
            height: (logical_size.height * scale).round() as u32,
            scale,
        };

        let (tx, rx) = mpsc::unbounded_channel();
        let events_tx = Arc::new(Mutex::new(Some(tx)));

        let window = config.window.map(|w| {
            Arc::new(SimulatedWindow {
                state: Mutex::new(SimulatedWindowSnapshot {
                    title: w.title,
                    frame: Rect {
                        origin,
                        size: logical_size,
                    },
                    min_size: None,
                    max_size: None,
                    visible: w.visible,
                    maximized: false,
                    minimized: false,
                    fullscreen: false,
                    closed: false,
                    activated_count: 0,
                }),
                events_tx: events_tx.clone(),
            })
        });

        let state = Arc::new(SimulatedViewState {
            id,
            initial_data: config.initial_data,
            metrics: Mutex::new(metrics),
            cursor: Mutex::new("default".to_owned()),
            frame_requests: AtomicU64::new(0),
            present_count: AtomicU64::new(0),
            activity: Notify::new(),
            events_tx,
            events_rx: AsyncMutex::new(rx),
            window,
        });

        let ctrl = SimulatedViewControl {
            state: state.clone(),
        };
        self.views.lock().unwrap().push(ctrl);
        self.view_added.notify_waiters();

        Ok(Arc::new(SimulatedView { state }))
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.screens.lock().unwrap().clone()
    }

    fn screens_revision(&self) -> u64 {
        *self.screens_rev.borrow()
    }

    async fn wait_screens_change(&self, seen: u64) -> Result<u64, ViewError> {
        let mut rx = self.screens_rev.subscribe();
        rx.wait_for(|&r| r != seen)
            .await
            .map(|r| *r)
            .map_err(|_| ViewError::Closed)
    }
}

struct SimulatedViewState {
    id: ViewId,
    initial_data: Option<String>,
    metrics: Mutex<ViewMetrics>,
    cursor: Mutex<String>,
    frame_requests: AtomicU64,
    present_count: AtomicU64,
    activity: Notify,
    events_tx: Arc<Mutex<Option<mpsc::UnboundedSender<ViewEvent>>>>,
    events_rx: AsyncMutex<mpsc::UnboundedReceiver<ViewEvent>>,
    window: Option<Arc<SimulatedWindow>>,
}

struct SimulatedView {
    state: Arc<SimulatedViewState>,
}

#[async_trait]
impl View for SimulatedView {
    fn id(&self) -> ViewId {
        self.state.id
    }

    fn metrics(&self) -> ViewMetrics {
        *self.state.metrics.lock().unwrap()
    }

    fn window(&self) -> Option<Arc<dyn Window>> {
        self.state
            .window
            .as_ref()
            .map(|w| w.clone() as Arc<dyn Window>)
    }

    fn request_frame(&self) {
        self.state.frame_requests.fetch_add(1, Ordering::Relaxed);
        self.state.activity.notify_waiters();
    }

    fn present(&self) {
        self.state.present_count.fetch_add(1, Ordering::Relaxed);
        self.state.activity.notify_waiters();
    }

    fn set_cursor(&self, cursor: &str) {
        *self.state.cursor.lock().unwrap() = cursor.to_owned();
    }

    async fn next_event(&self) -> Option<ViewEvent> {
        self.state.events_rx.lock().await.recv().await
    }
}

struct SimulatedWindow {
    state: Mutex<SimulatedWindowSnapshot>,
    events_tx: Arc<Mutex<Option<mpsc::UnboundedSender<ViewEvent>>>>,
}

impl Window for SimulatedWindow {
    fn frame(&self) -> Rect {
        self.state.lock().unwrap().frame
    }

    fn set_frame(&self, frame: Rect) {
        self.state.lock().unwrap().frame = frame;
    }

    fn set_title(&self, title: &str) {
        self.state.lock().unwrap().title = title.to_owned();
    }

    fn set_min_size(&self, size: Option<Size>) {
        self.state.lock().unwrap().min_size = size;
    }

    fn set_max_size(&self, size: Option<Size>) {
        self.state.lock().unwrap().max_size = size;
    }

    fn show(&self) {
        self.state.lock().unwrap().visible = true;
    }

    fn hide(&self) {
        self.state.lock().unwrap().visible = false;
    }

    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.events_tx.lock().unwrap().take();
    }

    fn drag(&self) {}

    fn is_maximized(&self) -> bool {
        self.state.lock().unwrap().maximized
    }

    fn set_maximized(&self, maximized: bool) {
        self.state.lock().unwrap().maximized = maximized;
    }

    fn set_minimized(&self, minimized: bool) {
        self.state.lock().unwrap().minimized = minimized;
    }

    fn is_fullscreen(&self) -> bool {
        self.state.lock().unwrap().fullscreen
    }

    fn set_fullscreen(&self, fullscreen: bool, _screen: Option<ScreenId>) {
        self.state.lock().unwrap().fullscreen = fullscreen;
    }

    fn activate(&self) {
        self.state.lock().unwrap().activated_count += 1;
    }
}
