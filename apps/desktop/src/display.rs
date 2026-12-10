//! `WaftDisplay` capability and main-thread `DesktopClient` (`EmbedderClient`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Notify, mpsc, oneshot};
use waft_embedder::{
    EmbedderClient, Frame, KeyData, PlatformRef, PointerReport, RequestId, ViewFocusEvent,
    ViewFocusState, ViewId as WaftViewId, ViewRef,
};
use waos_cap_views::{
    Display, ScreenInfo, View, ViewConfig, ViewError, ViewEvent, ViewMetrics, Window,
};
use wgpu_core::global::Global;

use crate::commands::{MainBridge, MainCmd, WindowCmd};
use crate::convert::{
    from_waft_key, from_waft_metrics, from_waft_pointer, from_waft_rect, snapshot_screens,
    to_waft_rect, to_waft_size, to_waft_window_config,
};
use crate::surface::WaftSurfaceTarget;
use crate::view::{WaftView, WaftWindow, WindowCaches};

struct ScreensState {
    screens: Mutex<Vec<ScreenInfo>>,
    revision: AtomicU64,
    notify: Notify,
}

impl ScreensState {
    fn new(initial: Vec<ScreenInfo>) -> Self {
        Self {
            screens: Mutex::new(initial),
            revision: AtomicU64::new(0),
            notify: Notify::new(),
        }
    }

    fn update(&self, next: Vec<ScreenInfo>) {
        *self.screens.lock().unwrap_or_else(|p| p.into_inner()) = next;
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }
}

/// Host `Display` capability backed by `waft-embedder`.
pub struct WaftDisplay {
    bridge: MainBridge,
    screens: Arc<ScreensState>,
}

impl WaftDisplay {
    /// Requests the desktop event loop to quit with `exit_code`.
    pub fn quit(&self, exit_code: i32) {
        let _ = self.bridge.send(MainCmd::Quit(exit_code));
    }
}

#[async_trait]
impl Display for WaftDisplay {
    async fn request_view(&self, config: ViewConfig) -> Result<Arc<dyn View>, ViewError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if !self.bridge.send(MainCmd::RequestView {
            config,
            reply: reply_tx,
        }) {
            return Err(ViewError::Closed);
        }
        reply_rx.await.unwrap_or(Err(ViewError::Closed))
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.screens
            .screens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn screens_revision(&self) -> u64 {
        self.screens.revision.load(Ordering::Acquire)
    }

    async fn wait_screens_change(&self, seen: u64) -> Result<u64, ViewError> {
        loop {
            let notified = self.screens.notify.notified();
            let current = self.screens.revision.load(Ordering::Acquire);
            if current != seen {
                return Ok(current);
            }
            notified.await;
        }
    }
}

struct PendingView {
    visible: bool,
    reply: oneshot::Sender<Result<Arc<dyn View>, ViewError>>,
}

struct TrackedView {
    events_tx: mpsc::UnboundedSender<ViewEvent>,
    metrics: Arc<Mutex<ViewMetrics>>,
    window_caches: WindowCaches,
}

/// Main-thread `waft-embedder` client driving `WaftDisplay`.
pub struct DesktopClient {
    platform: PlatformRef,
    gpu_instance: Arc<Global>,
    bridge: MainBridge,
    cmd_rx: mpsc::UnboundedReceiver<MainCmd>,
    screens: Arc<ScreensState>,
    pending: HashMap<RequestId, PendingView>,
    views: HashMap<WaftViewId, TrackedView>,
    focused_view: Option<WaftViewId>,
}

impl DesktopClient {
    pub fn new(platform: PlatformRef, gpu_instance: Arc<Global>) -> (Self, Arc<WaftDisplay>) {
        let (tx, cmd_rx) = mpsc::unbounded_channel();
        let bridge = MainBridge::new(tx, platform.dispatcher());
        let screens = Arc::new(ScreensState::new(snapshot_screens(&platform)));
        let display = Arc::new(WaftDisplay {
            bridge: bridge.clone(),
            screens: screens.clone(),
        });
        let client = Self {
            platform,
            gpu_instance,
            bridge,
            cmd_rx,
            screens,
            pending: HashMap::new(),
            views: HashMap::new(),
            focused_view: None,
        };
        (client, display)
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                MainCmd::RequestView { config, reply } => self.handle_request_view(config, reply),
                MainCmd::RequestFrame(id) => self.platform.request_frame(id),
                MainCmd::SetCursor(id, kind) => {
                    if let Some(v) = self.platform.view(id) {
                        v.host().activate_system_cursor(0, kind);
                    }
                }
                MainCmd::Window(id, win_cmd) => self.handle_window_cmd(id, win_cmd),
                MainCmd::Quit(code) => self.handle_quit(code),
            }
        }
    }

    fn handle_request_view(
        &mut self,
        config: ViewConfig,
        reply: oneshot::Sender<Result<Arc<dyn View>, ViewError>>,
    ) {
        let visible = config.window.as_ref().is_none_or(|w| w.visible);
        let waft_cfg = to_waft_window_config(config.window);
        match self.platform.request_view(waft_cfg, config.initial_data) {
            Ok(req_id) => {
                self.pending.insert(req_id, PendingView { visible, reply });
            }
            Err(err) => {
                let _ = reply.send(Err(ViewError::Failed(err.to_string())));
            }
        }
    }

    fn handle_window_cmd(&self, id: WaftViewId, cmd: WindowCmd) {
        let win = self.platform.view(id).and_then(|v| v.window());
        match cmd {
            WindowCmd::Frame(reply) => {
                let rect = win.map(|w| from_waft_rect(w.frame())).unwrap_or_default();
                let _ = reply.send(rect);
            }
            WindowCmd::IsMaximized(reply) => {
                let _ = reply.send(win.is_some_and(|w| w.is_maximized()));
            }
            WindowCmd::IsFullscreen(reply) => {
                let _ = reply.send(win.is_some_and(|w| w.is_fullscreen()));
            }
            WindowCmd::SetFrame(rect) => {
                if let Some(w) = win {
                    w.set_frame(to_waft_rect(rect), None);
                }
            }
            WindowCmd::SetTitle(title) => {
                if let Some(w) = win {
                    w.set_title(&title);
                }
            }
            WindowCmd::SetMinSize(size) => {
                if let Some(limits) = win.as_ref().and_then(|w| w.size_limits()) {
                    limits.set_min_size(size.map(to_waft_size));
                }
            }
            WindowCmd::SetMaxSize(size) => {
                if let Some(limits) = win.as_ref().and_then(|w| w.size_limits()) {
                    limits.set_max_size(size.map(to_waft_size));
                }
            }
            WindowCmd::Show => {
                if let Some(w) = win {
                    w.show();
                }
            }
            WindowCmd::Hide => {
                if let Some(w) = win {
                    w.hide();
                }
            }
            WindowCmd::Close => {
                if let Some(w) = win {
                    w.close();
                }
            }
            WindowCmd::Drag => {
                if let Some(w) = win {
                    w.drag();
                }
            }
            WindowCmd::SetMaximized(v) => {
                if let Some(w) = win {
                    w.set_maximized(v);
                }
            }
            WindowCmd::SetMinimized(v) => {
                if let Some(w) = win {
                    w.set_minimized(v);
                }
            }
            WindowCmd::SetFullscreen(v, screen) => {
                if let Some(w) = win {
                    w.set_fullscreen(v, screen.map(|s| waft_embedder::ScreenId(s.raw())));
                }
            }
            WindowCmd::Activate => {
                if let Some(w) = win {
                    w.activate();
                }
            }
        }
    }

    fn handle_quit(&self, code: i32) {
        if let Some(exit) = self.platform.app_exit() {
            exit.quit(code);
        } else {
            std::process::exit(code);
        }
    }

    fn create_surface(
        &self,
        id: WaftViewId,
        waft_view: &ViewRef,
    ) -> Option<Arc<WaftSurfaceTarget>> {
        let raw = waft_view.window()?.native_handle()?;
        match WaftSurfaceTarget::from_raw_window(self.gpu_instance.clone(), raw) {
            Ok(target) => Some(Arc::new(target)),
            Err(err) => {
                tracing::warn!("could not create GPU surface for view {}: {err}", id.0);
                None
            }
        }
    }
}

impl EmbedderClient for DesktopClient {
    fn wake(&mut self, _elapsed: Duration) {
        self.drain_commands();
    }

    fn frame(&mut self, views: &[WaftViewId], frame: Frame) {
        let timestamp_ns = frame.elapsed.as_nanos() as u64;
        for id in views {
            if let Some(tracked) = self.views.get(id) {
                let _ = tracked.events_tx.send(ViewEvent::Frame { timestamp_ns });
            }
        }
    }

    fn view_added(&mut self, id: WaftViewId) {
        let Some(waft_view) = self.platform.view(id) else {
            return;
        };
        let Some(pending) = waft_view
            .request_id()
            .and_then(|req| self.pending.remove(&req))
        else {
            return;
        };

        let metrics = Arc::new(Mutex::new(from_waft_metrics(waft_view.metrics())));
        let window_caches = snapshot_window_caches(&waft_view);
        let surface = self.create_surface(id, &waft_view);

        // Guests draw directly to the GPU swapchain (not via `waft`'s `View::present`),
        // so show and activate the window once its surface is ready.
        if pending.visible
            && let Some(w) = waft_view.window()
        {
            w.show();
            w.activate();
        }

        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let window: Option<Arc<dyn Window>> = waft_view.window().map(|_| {
            Arc::new(WaftWindow::new(
                id,
                self.bridge.clone(),
                window_caches.clone(),
            )) as Arc<dyn Window>
        });

        self.views.insert(
            id,
            TrackedView {
                events_tx,
                metrics: metrics.clone(),
                window_caches,
            },
        );
        self.focused_view = Some(id);

        let view: Arc<dyn View> = Arc::new(WaftView::new(
            id,
            metrics,
            surface,
            window,
            events_rx,
            self.bridge.clone(),
        ));
        let _ = pending.reply.send(Ok(view));
    }

    fn view_request_failed(&mut self, request: RequestId, error: waft_embedder::ViewError) {
        if let Some(pending) = self.pending.remove(&request) {
            let _ = pending
                .reply
                .send(Err(ViewError::Failed(error.to_string())));
        }
    }

    fn view_metrics_changed(&mut self, id: WaftViewId) {
        if let (Some(waft_view), Some(tracked)) = (self.platform.view(id), self.views.get(&id)) {
            let metrics = from_waft_metrics(waft_view.metrics());
            *tracked.metrics.lock().unwrap_or_else(|p| p.into_inner()) = metrics;
            let _ = tracked.events_tx.send(ViewEvent::Metrics(metrics));
        }
    }

    fn view_removed(&mut self, id: WaftViewId) {
        self.views.remove(&id);
        if self.focused_view == Some(id) {
            self.focused_view = None;
        }
    }

    fn screens_changed(&mut self) {
        self.screens.update(snapshot_screens(&self.platform));
    }

    fn platform_brightness_changed(&mut self) {}

    fn locales_changed(&mut self) {}

    fn view_focus_changed(&mut self, event: ViewFocusEvent) {
        let focused = event.state == ViewFocusState::Focused;
        if focused {
            self.focused_view = Some(event.view_id);
        }
        if let Some(tracked) = self.views.get(&event.view_id) {
            let _ = tracked.events_tx.send(ViewEvent::Focus(focused));
        }
    }

    fn pointer_reports(&mut self, reports: Vec<PointerReport>) {
        for report in reports {
            let Some(tracked) = self.views.get(&report.view_id) else {
                continue;
            };
            let scale = tracked
                .metrics
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .scale
                .max(1.0);
            if let Some(ev) = from_waft_pointer(report, scale) {
                let _ = tracked.events_tx.send(ViewEvent::Pointer(ev));
            }
        }
    }

    fn key_data(&mut self, data: KeyData) -> bool {
        let Some(target) = self
            .focused_view
            .or_else(|| self.views.keys().next().copied())
        else {
            return false;
        };
        let Some(tracked) = self.views.get(&target) else {
            return false;
        };
        let _ = tracked.events_tx.send(ViewEvent::Key(from_waft_key(data)));
        true
    }

    fn view_close_requested(&mut self, view: WaftViewId) {
        if let Some(tracked) = self.views.get(&view) {
            let _ = tracked.events_tx.send(ViewEvent::CloseRequested);
        }
    }

    fn window_changed(&mut self, view: WaftViewId) {
        if let (Some(waft_view), Some(tracked)) = (self.platform.view(view), self.views.get(&view))
            && let Some(w) = waft_view.window()
        {
            tracked.window_caches.update(
                from_waft_rect(w.frame()),
                w.is_maximized(),
                w.is_fullscreen(),
            );
        }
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
