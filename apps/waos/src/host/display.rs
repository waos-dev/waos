//! Pure `waft::Shell`-hosted capability runtime (`start_host`, `WaftDisplayHub`, `GuestViews`).
//!
//! Replaces the legacy raw `EmbedderClient` wrapper:
//! - Guest views render into zero-copy [`CompositionSurfaceTarget`]s and live in
//!   `Entity<GuestViews>`, mounted by `MultiViewApp` as regular `ProgramCanvas` widgets.
//! - Platform notifications arrive via Waft's `WidgetsBindingObserver` and `ServicesBinding`.
//! - Cross-thread guest capability calls arrive on `mpsc::UnboundedReceiver<MainCmd>` driven by
//!   `app.spawn(...)`, with `!Send` futures running natively on Waft's executor.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use waft::{
    App, CompositionLayer, Context, Entity, FrameCallback, ListenableObject, Listener,
    SchedulerBinding, ViewFocusEvent, ViewId as WaftViewId, ViewRef, WidgetsBinding,
    WidgetsBindingObserver,
};
use waft_embedder::{
    Locale, RequestId as WaftRequestId, ViewError as WaftViewError, ViewFocusState,
};
use waft_services::{ServicesBinding, SystemMouseCursor, SystemMouseCursors};
use waos_cap_views::{
    Display, DisplayFactory, ManagedWindow, RequestId, ScreenInfo, View, ViewChange, ViewConfig,
    ViewError, ViewEvent, ViewId, ViewMetrics, Window, WindowManager,
};
use wgpu_core::global::Global;

use super::clipboard::{MainClipboard, WaftClipboard};
use super::commands::{MainBridge, MainCmd, WindowCmd};
use super::convert::{
    from_waft_metrics, from_waft_rect, snapshot_screens, to_waft_rect, to_waft_size,
    to_waft_window_config,
};
use super::file_picker::{MainFilePicker, WaftFilePicker};
use super::surface::CompositionSurfaceTarget;
use super::system::WaftSystem;
use super::view::{WaftView, WaftWindow, WindowCaches};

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

/// Multi-app display coordinator: mints one isolated [`WaftDisplay`] per `app_id` and tracks all
/// open guest windows for [`WindowManager`].
pub struct WaftDisplayHub {
    bridge: MainBridge,
    screens: Arc<ScreensState>,
    per_app: Mutex<HashMap<String, Arc<SharedViewsState>>>,
    window_index: Mutex<HashMap<WaftViewId, ManagedWindow>>,
}

impl WaftDisplayHub {
    fn new(bridge: MainBridge, screens: Arc<ScreensState>) -> Self {
        Self {
            bridge,
            screens,
            per_app: Mutex::new(HashMap::new()),
            window_index: Mutex::new(HashMap::new()),
        }
    }

    fn state_for(&self, app_id: &str) -> Arc<SharedViewsState> {
        self.per_app
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(app_id.to_owned())
            .or_insert_with(|| Arc::new(SharedViewsState::new()))
            .clone()
    }

    fn register_window(&self, id: WaftViewId, app_id: String, title: String, focused: bool) {
        let mut index = self.window_index.lock().unwrap_or_else(|p| p.into_inner());
        if focused {
            for win in index.values_mut() {
                win.focused = false;
            }
        }
        index.insert(
            id,
            ManagedWindow {
                app_id,
                view_id: ViewId::new(id.0),
                title,
                focused,
            },
        );
    }

    fn unregister_window(&self, id: WaftViewId) {
        self.window_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
    }

    fn set_window_title(&self, id: WaftViewId, title: String) {
        if let Some(win) = self
            .window_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&id)
        {
            win.title = title;
        }
    }

    fn set_window_focus(&self, id: WaftViewId, focused: bool) {
        let mut index = self.window_index.lock().unwrap_or_else(|p| p.into_inner());
        if focused {
            for (vid, win) in index.iter_mut() {
                win.focused = *vid == id;
            }
        } else if let Some(win) = index.get_mut(&id) {
            win.focused = false;
        }
    }

    /// Requests the Waft application to quit with `exit_code`.
    pub fn quit(&self, exit_code: i32) {
        let _ = self.bridge.send(MainCmd::Quit(exit_code));
    }
}

impl DisplayFactory for WaftDisplayHub {
    fn display_for(&self, app_id: &str) -> Arc<dyn Display> {
        Arc::new(WaftDisplay {
            app_id: app_id.to_owned(),
            bridge: self.bridge.clone(),
            screens: self.screens.clone(),
            shared: self.state_for(app_id),
        })
    }
}

impl WindowManager for WaftDisplayHub {
    fn windows(&self) -> Vec<ManagedWindow> {
        self.window_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn focus(&self, view_id: ViewId) {
        self.bridge
            .send_window(WaftViewId(view_id.raw()), WindowCmd::Activate);
    }

    fn close(&self, view_id: ViewId) {
        self.bridge
            .send_window(WaftViewId(view_id.raw()), WindowCmd::Close);
    }

    fn close_app_windows(&self, app_id: &str) {
        let _ = self
            .bridge
            .send(MainCmd::CloseAppWindows(app_id.to_owned()));
    }
}

struct WaftDisplay {
    app_id: String,
    bridge: MainBridge,
    screens: Arc<ScreensState>,
    shared: Arc<SharedViewsState>,
}

impl Display for WaftDisplay {
    fn request_view(&self, config: ViewConfig) -> Result<RequestId, ViewError> {
        let request_id = self.shared.alloc_request_id();
        if !self.bridge.send(MainCmd::RequestView {
            app_id: self.app_id.clone(),
            request_id,
            config,
        }) {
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

/// Snapshot handed to `ui::program_canvas::ProgramCanvas` for one live guest view.
#[derive(Clone)]
pub struct GuestViewHandle {
    pub view_id: WaftViewId,
    pub layer: Arc<dyn CompositionLayer>,
    pub cursor: SystemMouseCursor,
    pub events_tx: mpsc::UnboundedSender<ViewEvent>,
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
    metrics: Arc<Mutex<ViewMetrics>>,
    window_caches: WindowCaches,
    frame_scheduled: Arc<AtomicBool>,
}

/// Reactive Waft entity tracking all pending and open guest views.
pub struct GuestViews {
    gpu_instance: Arc<Global>,
    bridge: MainBridge,
    hub: Arc<WaftDisplayHub>,
    pending: HashMap<WaftRequestId, PendingGuestView>,
    active: HashMap<WaftViewId, ActiveGuestView>,
}

impl GuestViews {
    /// Returns the canvas handle for `view_id` if it belongs to a WaOS guest app.
    pub fn canvas(&self, view_id: WaftViewId) -> Option<GuestViewHandle> {
        let v = self.active.get(&view_id)?;
        Some(GuestViewHandle {
            view_id,
            layer: v.layer.clone(),
            cursor: v.cursor,
            events_tx: v.events_tx.clone(),
        })
    }

    pub fn is_guest_view(&self, view_id: WaftViewId) -> bool {
        self.active.contains_key(&view_id)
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
        let window: Option<Arc<dyn Window>> = waft_view.window().map(|_| {
            Arc::new(WaftWindow::new(
                id,
                self.bridge.clone(),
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
            self.bridge.clone(),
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

/// Host capabilities produced inside `waft::Shell` for `waos-boot::System`.
pub struct WaftHost {
    pub display_hub: Arc<WaftDisplayHub>,
    pub system: Arc<WaftSystem>,
    pub clipboard: Arc<WaftClipboard>,
    pub file_picker: Arc<WaftFilePicker>,
}

struct HostObserver {
    guest_views: Entity<GuestViews>,
    screens: Arc<ScreensState>,
    system: Arc<WaftSystem>,
    hub: Arc<WaftDisplayHub>,
}

impl WidgetsBindingObserver for HostObserver {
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
        self.screens.update(snapshot_screens(&app.platform()));
        self.guest_views
            .update(app, |views, cx| views.on_metrics_changed(cx));
    }

    fn did_change_view_focus(&self, _app: &mut App, event: ViewFocusEvent) {
        self.hub
            .set_window_focus(event.view_id, event.state == ViewFocusState::Focused);
    }

    fn did_change_platform_brightness(&self, app: &mut App) {
        self.system
            .update_brightness(app.platform().platform_brightness());
    }

    fn did_change_locales(&self, app: &mut App, _locales: Option<&[Locale]>) {
        self.system.update_locales(app.platform().locales());
    }

    fn did_request_view_close(&self, app: &mut App, view: WaftViewId) -> bool {
        self.guest_views.read(app).on_view_close_requested(view)
    }
}

/// Initializes WaOS's Waft host capabilities directly inside `waft::Shell`'s `App`.
pub fn start_host(app: &mut App, gpu_instance: Arc<Global>) -> (WaftHost, Entity<GuestViews>) {
    let platform = app.platform();
    let (tx, mut cmd_rx) = mpsc::unbounded_channel();
    let bridge = MainBridge::new(tx);
    let screens = Arc::new(ScreensState::new(snapshot_screens(&platform)));
    let system = Arc::new(WaftSystem::from_platform(&platform));
    let clipboard = Arc::new(WaftClipboard::new(bridge.clone()));
    let file_picker = Arc::new(WaftFilePicker::new(bridge.clone()));
    let hub = Arc::new(WaftDisplayHub::new(bridge.clone(), screens.clone()));

    let guest_views = app.new_entity(|_cx| GuestViews {
        gpu_instance,
        bridge: bridge.clone(),
        hub: hub.clone(),
        pending: HashMap::new(),
        active: HashMap::new(),
    });

    // Observe platform view/metrics/focus/brightness/locale/close events via Waft's binding.
    let observer = Rc::new(HostObserver {
        guest_views: guest_views.clone(),
        screens,
        system: system.clone(),
        hub: hub.clone(),
    });
    WidgetsBinding::instance(app).add_observer(app, observer);

    // Observe clipboard changes via Waft's ServicesBinding.
    let cb_notifier = ServicesBinding::instance(app).clipboard(app);
    let cb_for_listener = clipboard.clone();
    cb_notifier.add_listener(
        app,
        Listener::new(move |_| cb_for_listener.notify_changed()),
    );

    // Drain cross-thread capability commands onto `app` without manual polling.
    let main_clipboard = MainClipboard::new();
    let cmd_views = guest_views.clone();
    let cmd_hub = hub.clone();
    let cmd_bridge = bridge;
    app.spawn(async move |cx| {
        while let Some(cmd) = cmd_rx.recv().await {
            cx.update(|app| {
                handle_main_cmd(app, cmd, &cmd_views, &cmd_hub, &main_clipboard, &cmd_bridge);
            });
        }
    });

    let host = WaftHost {
        display_hub: hub,
        system,
        clipboard,
        file_picker,
    };
    (host, guest_views)
}

fn handle_main_cmd(
    app: &mut App,
    cmd: MainCmd,
    guest_views: &Entity<GuestViews>,
    hub: &Arc<WaftDisplayHub>,
    main_clipboard: &MainClipboard,
    bridge: &MainBridge,
) {
    match cmd {
        MainCmd::RequestView {
            app_id,
            request_id,
            config,
        } => {
            guest_views.update(app, |views, cx| {
                views.request_view(app_id, request_id, config, cx);
            });
        }
        MainCmd::RequestFrame(id) => {
            guest_views.update(app, |views, cx| views.schedule_guest_frame(id, cx));
        }
        MainCmd::SetCursor(id, cursor) => {
            guest_views.update(app, |views, cx| views.set_cursor(id, cursor, cx));
        }
        MainCmd::Window(id, win_cmd) => handle_window_cmd(app, hub, id, win_cmd),
        MainCmd::CloseAppWindows(app_id) => {
            guest_views.read(app).close_app_windows(&app_id, app);
        }
        MainCmd::ClipboardItems { reply } => {
            main_clipboard.list_items(app, bridge.clone(), reply);
        }
        MainCmd::ClipboardRead { id, mime, reply } => {
            main_clipboard.read_item(app, id, mime, reply);
        }
        MainCmd::ClipboardDropItem(id) => main_clipboard.drop_item(id),
        MainCmd::ClipboardWrite {
            items,
            options,
            reply,
        } => main_clipboard.write(app, items, options, reply),
        MainCmd::PickOpenFile {
            parent,
            options,
            reply,
        } => MainFilePicker::open_file(app, parent, options, reply),
        MainCmd::PickOpenFiles {
            parent,
            options,
            reply,
        } => MainFilePicker::open_files(app, parent, options, reply),
        MainCmd::PickOpenFolder {
            parent,
            options,
            reply,
        } => MainFilePicker::open_folder(app, parent, options, reply),
        MainCmd::PickSaveFile {
            parent,
            options,
            reply,
        } => MainFilePicker::save_file(app, parent, options, reply),
        MainCmd::Quit(code) => {
            if let Some(exit) = app.platform().app_exit() {
                exit.quit(code);
            } else {
                std::process::exit(code);
            }
        }
    }
}

fn handle_window_cmd(app: &App, hub: &WaftDisplayHub, id: WaftViewId, cmd: WindowCmd) {
    let platform = app.platform();
    let Some(w) = platform.view(id).and_then(|v| v.window()) else {
        return;
    };
    match cmd {
        WindowCmd::SetFrame(rect) => w.set_frame(to_waft_rect(rect), None),
        WindowCmd::SetTitle(title) => {
            hub.set_window_title(id, title.clone());
            w.set_title(&title);
        }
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
        WindowCmd::Activate => {
            w.show();
            w.activate();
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
