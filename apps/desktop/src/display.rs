//! `WaftDisplay` capability and main-thread `DesktopClient` (`EmbedderClient`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use waft_embedder::{
    EmbedderClient, Frame, KeyData, PlatformRef, PointerReport, RequestId as WaftRequestId,
    ViewFocusEvent, ViewFocusState, ViewId as WaftViewId, ViewRef,
};
use waos_cap_views::{
    Display, RequestId, ScreenInfo, View, ViewChange, ViewConfig, ViewError, ViewEvent, ViewId,
    ViewMetrics, Window,
};
use wgpu_core::global::Global;

use crate::clipboard::{MainClipboard, WaftClipboard};
use crate::commands::{MainBridge, MainCmd, MainTasks, WindowCmd};
use crate::convert::{
    from_waft_key, from_waft_metrics, from_waft_pointer, from_waft_rect, snapshot_screens,
    to_waft_rect, to_waft_size, to_waft_window_config,
};
use crate::file_picker::{MainFilePicker, WaftFilePicker};
use crate::surface::WaftSurfaceTarget;
use crate::system::WaftSystem;
use crate::view::{WaftView, WaftWindow, WindowCaches};

struct ScreensState {
    screens: Mutex<Vec<ScreenInfo>>,
    tx: watch::Sender<u64>,
}

impl ScreensState {
    fn new(initial: Vec<ScreenInfo>) -> Self {
        Self {
            screens: Mutex::new(initial),
            tx: watch::Sender::new(0),
        }
    }

    fn update(&self, next: Vec<ScreenInfo>) {
        *self.screens.lock().unwrap_or_else(|p| p.into_inner()) = next;
        self.tx.send_modify(|rev| *rev += 1);
    }
}

struct SharedViewsState {
    next_request_id: AtomicU64,
    active_views: Mutex<Vec<(ViewId, Arc<dyn View>)>>,
    change_subscribers: Mutex<Vec<mpsc::UnboundedSender<ViewChange>>>,
}

impl SharedViewsState {
    fn new() -> Self {
        Self {
            next_request_id: AtomicU64::new(1),
            active_views: Mutex::new(Vec::new()),
            change_subscribers: Mutex::new(Vec::new()),
        }
    }

    fn alloc_request_id(&self) -> RequestId {
        RequestId::new(self.next_request_id.fetch_add(1, Ordering::Relaxed))
    }

    fn emit_change(&self, make: impl Fn() -> ViewChange) {
        let mut subs = self
            .change_subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        subs.retain(|tx| tx.send(make()).is_ok());
    }

    fn add_view(&self, view: Arc<dyn View>) {
        self.active_views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((view.id(), view.clone()));
        self.emit_change(|| ViewChange::Added(view.clone()));
    }

    fn remove_view(&self, id: ViewId) {
        self.active_views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(vid, _)| *vid != id);
        self.emit_change(|| ViewChange::Removed(id));
    }

    fn fail_request(&self, request_id: RequestId, error: ViewError) {
        self.emit_change(|| ViewChange::RequestFailed {
            request_id,
            error: error.clone(),
        });
    }
}

/// Host `Display` capability backed by `waft-embedder`.
pub struct WaftDisplay {
    bridge: MainBridge,
    screens: Arc<ScreensState>,
    shared: Arc<SharedViewsState>,
}

impl WaftDisplay {
    /// Requests the desktop event loop to quit with `exit_code`.
    pub fn quit(&self, exit_code: i32) {
        let _ = self.bridge.send(MainCmd::Quit(exit_code));
    }
}

impl Display for WaftDisplay {
    fn request_view(&self, config: ViewConfig) -> Result<RequestId, ViewError> {
        let request_id = self.shared.alloc_request_id();
        if !self
            .bridge
            .send(MainCmd::RequestView { request_id, config })
        {
            return Err(ViewError::Closed);
        }
        Ok(request_id)
    }

    fn views(&self) -> Vec<Arc<dyn View>> {
        self.shared
            .active_views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn subscribe_view_changes(&self) -> mpsc::UnboundedReceiver<ViewChange> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.shared
            .change_subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(tx);
        rx
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.screens
            .screens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn subscribe_screen_changes(&self) -> watch::Receiver<u64> {
        self.screens.tx.subscribe()
    }
}

struct PendingView {
    request_id: RequestId,
    initial_data: Option<String>,
    visible: bool,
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
    tasks: MainTasks,
    screens: Arc<ScreensState>,
    system: Arc<WaftSystem>,
    clipboard: Arc<WaftClipboard>,
    main_clipboard: MainClipboard,
    shared: Arc<SharedViewsState>,
    pending: HashMap<WaftRequestId, PendingView>,
    views: HashMap<WaftViewId, TrackedView>,
    focused_view: Option<WaftViewId>,
}

/// Host capabilities produced alongside `DesktopClient` for `waos-boot`.
pub struct DesktopHost {
    pub display: Arc<WaftDisplay>,
    pub system: Arc<WaftSystem>,
    pub clipboard: Arc<WaftClipboard>,
    pub file_picker: Arc<WaftFilePicker>,
}

impl DesktopClient {
    pub fn new(platform: PlatformRef, gpu_instance: Arc<Global>) -> (Self, DesktopHost) {
        let (tx, cmd_rx) = mpsc::unbounded_channel();
        let dispatcher = platform.dispatcher();
        let bridge = MainBridge::new(tx, dispatcher.clone());
        let tasks = MainTasks::new(dispatcher);
        let screens = Arc::new(ScreensState::new(snapshot_screens(&platform)));
        let system = Arc::new(WaftSystem::from_platform(&platform));
        let clipboard = Arc::new(WaftClipboard::new(bridge.clone()));
        let file_picker = Arc::new(WaftFilePicker::new(bridge.clone()));
        let shared = Arc::new(SharedViewsState::new());
        let display = Arc::new(WaftDisplay {
            bridge: bridge.clone(),
            screens: screens.clone(),
            shared: shared.clone(),
        });
        let client = Self {
            platform,
            gpu_instance,
            bridge,
            cmd_rx,
            tasks,
            screens,
            system: system.clone(),
            clipboard: clipboard.clone(),
            main_clipboard: MainClipboard::new(),
            shared,
            pending: HashMap::new(),
            views: HashMap::new(),
            focused_view: None,
        };
        let host = DesktopHost {
            display,
            system,
            clipboard,
            file_picker,
        };
        (client, host)
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                MainCmd::RequestView { request_id, config } => {
                    self.handle_request_view(request_id, config);
                }
                MainCmd::RequestFrame(id) => self.platform.request_frame(id),
                MainCmd::SetCursor(id, kind) => {
                    if let Some(v) = self.platform.view(id) {
                        v.host().activate_system_cursor(0, kind);
                    }
                }
                MainCmd::Window(id, win_cmd) => self.handle_window_cmd(id, win_cmd),
                MainCmd::ClipboardItems { reply } => {
                    self.main_clipboard.list_items(
                        &self.platform,
                        self.bridge.clone(),
                        &mut self.tasks,
                        reply,
                    );
                }
                MainCmd::ClipboardRead { id, mime, reply } => {
                    self.main_clipboard
                        .read_item(id, mime, &mut self.tasks, reply);
                }
                MainCmd::ClipboardDropItem(id) => self.main_clipboard.drop_item(id),
                MainCmd::ClipboardWrite {
                    items,
                    options,
                    reply,
                } => {
                    self.main_clipboard.write(
                        &self.platform,
                        items,
                        options,
                        &mut self.tasks,
                        reply,
                    );
                }
                MainCmd::PickOpenFile {
                    parent,
                    options,
                    reply,
                } => {
                    MainFilePicker::open_file(
                        &self.platform,
                        parent,
                        options,
                        &mut self.tasks,
                        reply,
                    );
                }
                MainCmd::PickOpenFiles {
                    parent,
                    options,
                    reply,
                } => {
                    MainFilePicker::open_files(
                        &self.platform,
                        parent,
                        options,
                        &mut self.tasks,
                        reply,
                    );
                }
                MainCmd::PickOpenFolder {
                    parent,
                    options,
                    reply,
                } => {
                    MainFilePicker::open_folder(
                        &self.platform,
                        parent,
                        options,
                        &mut self.tasks,
                        reply,
                    );
                }
                MainCmd::PickSaveFile {
                    parent,
                    options,
                    reply,
                } => {
                    MainFilePicker::save_file(
                        &self.platform,
                        parent,
                        options,
                        &mut self.tasks,
                        reply,
                    );
                }
                MainCmd::Quit(code) => self.handle_quit(code),
            }
        }
    }

    fn handle_request_view(&mut self, request_id: RequestId, config: ViewConfig) {
        let visible = config.window.as_ref().is_none_or(|w| w.visible);
        let waft_cfg = to_waft_window_config(config.window);
        let initial_data = config.initial_data;
        match self.platform.request_view(waft_cfg, initial_data.clone()) {
            Ok(waft_req) => {
                self.pending.insert(
                    waft_req,
                    PendingView {
                        request_id,
                        initial_data,
                        visible,
                    },
                );
            }
            Err(err) => {
                self.shared
                    .fail_request(request_id, ViewError::Failed(err.to_string()));
            }
        }
    }

    fn handle_window_cmd(&self, id: WaftViewId, cmd: WindowCmd) {
        let Some(w) = self.platform.view(id).and_then(|v| v.window()) else {
            return;
        };
        match cmd {
            WindowCmd::SetFrame(rect) => w.set_frame(to_waft_rect(rect), None),
            WindowCmd::SetTitle(title) => w.set_title(&title),
            WindowCmd::SetMinSize(size) => {
                if let Some(limits) = w.size_limits() {
                    limits.set_min_size(size.map(to_waft_size));
                }
            }
            WindowCmd::SetMaxSize(size) => {
                if let Some(limits) = w.size_limits() {
                    limits.set_max_size(size.map(to_waft_size));
                }
            }
            WindowCmd::Show => w.show(),
            WindowCmd::Hide => w.hide(),
            WindowCmd::Close => w.close(),
            WindowCmd::Drag => w.drag(),
            WindowCmd::SetMaximized(v) => w.set_maximized(v),
            WindowCmd::SetMinimized(v) => w.set_minimized(v),
            WindowCmd::SetFullscreen(v, screen) => {
                w.set_fullscreen(v, screen.map(|s| waft_embedder::ScreenId(s.raw())));
            }
            WindowCmd::Activate => w.activate(),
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

    fn refresh_window_caches(waft_view: &ViewRef, caches: &WindowCaches) {
        if let Some(w) = waft_view.window() {
            caches.update(
                from_waft_rect(w.frame()),
                w.is_maximized(),
                w.is_fullscreen(),
            );
        }
    }
}

impl EmbedderClient for DesktopClient {
    fn wake(&mut self, _elapsed: Duration) {
        self.drain_commands();
        self.tasks.poll_all();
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
        let pending = waft_view
            .request_id()
            .and_then(|req| self.pending.remove(&req));
        let (request_id, initial_data, visible) = match pending {
            Some(p) => (p.request_id, p.initial_data, p.visible),
            None => (RequestId::new(0), None, true),
        };

        let metrics = Arc::new(Mutex::new(from_waft_metrics(waft_view.metrics())));
        let window_caches = snapshot_window_caches(&waft_view);
        let surface = self.create_surface(id, &waft_view);

        // Guests draw directly to the GPU swapchain (not via `waft`'s `View::present`),
        // so show and activate the window once its surface is ready.
        if visible && let Some(w) = waft_view.window() {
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
            request_id,
            initial_data,
            metrics,
            surface,
            window,
            events_rx,
            self.bridge.clone(),
        ));
        self.shared.add_view(view);
    }

    fn view_request_failed(&mut self, request: WaftRequestId, error: waft_embedder::ViewError) {
        if let Some(pending) = self.pending.remove(&request) {
            self.shared
                .fail_request(pending.request_id, ViewError::Failed(error.to_string()));
        }
    }

    fn view_metrics_changed(&mut self, id: WaftViewId) {
        if let (Some(waft_view), Some(tracked)) = (self.platform.view(id), self.views.get(&id)) {
            let metrics = from_waft_metrics(waft_view.metrics());
            *tracked.metrics.lock().unwrap_or_else(|p| p.into_inner()) = metrics;
            Self::refresh_window_caches(&waft_view, &tracked.window_caches);
            let _ = tracked.events_tx.send(ViewEvent::Metrics(metrics));
        }
    }

    fn view_removed(&mut self, id: WaftViewId) {
        self.views.remove(&id);
        if self.focused_view == Some(id) {
            self.focused_view = None;
        }
        self.shared.remove_view(ViewId::new(id.0));
    }

    fn screens_changed(&mut self) {
        self.screens.update(snapshot_screens(&self.platform));
    }

    fn platform_brightness_changed(&mut self) {
        self.system
            .update_brightness(self.platform.platform_brightness());
    }

    fn locales_changed(&mut self) {
        self.system.update_locales(self.platform.locales());
    }

    fn clipboard_changed(&mut self) {
        self.clipboard.notify_changed();
    }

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
        {
            Self::refresh_window_caches(&waft_view, &tracked.window_caches);
            let _ = tracked.events_tx.send(ViewEvent::WindowChanged);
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
