//! Multi-app `DesktopDisplayHub` (`DisplayFactory` + `WindowManager`) and main-thread
//! `DesktopClient` (`EmbedderClient`) hosting both zero-copy guest GPU views and the optional
//! native Waft Launcher `Shell`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use waft_embedder::{
    AppExitReply, AppLifecycleState, ClipboardEvent, DragReport, EditCommand, EmbedderClient,
    Frame, KeyData, PlatformRef, PointerReport, RequestId as WaftRequestId, TextEditingValue,
    TextInputAction, ViewFocusEvent, ViewFocusState, ViewId as WaftViewId, ViewRef,
};
use waos_cap_views::{
    Display, DisplayFactory, ManagedWindow, RequestId, ScreenInfo, View, ViewChange, ViewConfig,
    ViewError, ViewEvent, ViewId, ViewMetrics, Window, WindowManager,
};
use wgpu_core::global::Global;

use super::clipboard::{MainClipboard, WaftClipboard};
use super::commands::{MainBridge, MainCmd, MainTasks, WindowCmd};
use super::convert::{
    from_waft_key, from_waft_metrics, from_waft_pointer, from_waft_rect, snapshot_screens,
    to_waft_rect, to_waft_size, to_waft_window_config,
};
use super::file_picker::{MainFilePicker, WaftFilePicker};
use super::surface::WaftSurfaceTarget;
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
pub struct DesktopDisplayHub {
    bridge: MainBridge,
    screens: Arc<ScreensState>,
    per_app: Mutex<HashMap<String, Arc<SharedViewsState>>>,
    window_index: Mutex<HashMap<WaftViewId, ManagedWindow>>,
}

impl DesktopDisplayHub {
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

    /// Requests the desktop event loop to quit with `exit_code`.
    pub fn quit(&self, exit_code: i32) {
        let _ = self.bridge.send(MainCmd::Quit(exit_code));
    }
}

impl DisplayFactory for DesktopDisplayHub {
    fn display_for(&self, app_id: &str) -> Arc<dyn Display> {
        Arc::new(WaftDisplay {
            app_id: app_id.to_owned(),
            bridge: self.bridge.clone(),
            screens: self.screens.clone(),
            shared: self.state_for(app_id),
        })
    }
}

impl WindowManager for DesktopDisplayHub {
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

/// Per-app `Display` capability backed by `waft-embedder`.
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

struct PendingView {
    app_id: String,
    request_id: RequestId,
    title: String,
    initial_data: Option<String>,
    visible: bool,
}

struct TrackedView {
    app_id: String,
    events_tx: mpsc::UnboundedSender<ViewEvent>,
    metrics: Arc<Mutex<ViewMetrics>>,
    window_caches: WindowCaches,
}

/// Main-thread `waft-embedder` client driving per-app guest GPU views and the optional Waft shell.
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
    hub: Arc<DesktopDisplayHub>,
    pending: HashMap<WaftRequestId, PendingView>,
    views: HashMap<WaftViewId, TrackedView>,
    focused_view: Option<WaftViewId>,
    shell: Option<waft::Shell>,
}

/// Host capabilities produced alongside `DesktopClient` for `waos-boot`.
pub struct DesktopHost {
    pub display_hub: Arc<DesktopDisplayHub>,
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
        let hub = Arc::new(DesktopDisplayHub::new(bridge.clone(), screens.clone()));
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
            hub: hub.clone(),
            pending: HashMap::new(),
            views: HashMap::new(),
            focused_view: None,
            shell: None,
        };
        let host = DesktopHost {
            display_hub: hub,
            system,
            clipboard,
            file_picker,
        };
        (client, host)
    }

    /// Attaches a native Waft [`waft::Shell`] (e.g. the WaOS Launcher window) alongside guest views.
    pub fn attach_shell(&mut self, shell: waft::Shell) {
        self.shell = Some(shell);
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                MainCmd::RequestView {
                    app_id,
                    request_id,
                    config,
                } => self.handle_request_view(app_id, request_id, config),
                MainCmd::RequestFrame(id) => self.platform.request_frame(id),
                MainCmd::SetCursor(id, kind) => {
                    if let Some(v) = self.platform.view(id) {
                        v.host().activate_system_cursor(0, kind);
                    }
                }
                MainCmd::Window(id, win_cmd) => self.handle_window_cmd(id, win_cmd),
                MainCmd::CloseAppWindows(app_id) => self.handle_close_app_windows(&app_id),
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

    fn handle_request_view(&mut self, app_id: String, request_id: RequestId, config: ViewConfig) {
        let visible = config.window.as_ref().is_none_or(|w| w.visible);
        let title = config
            .window
            .as_ref()
            .map(|w| w.title.clone())
            .unwrap_or_default();
        let waft_cfg = to_waft_window_config(config.window);
        let initial_data = config.initial_data;
        match self.platform.request_view(waft_cfg, initial_data.clone()) {
            Ok(waft_req) => {
                self.pending.insert(
                    waft_req,
                    PendingView {
                        app_id,
                        request_id,
                        title,
                        initial_data,
                        visible,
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

    fn handle_window_cmd(&self, id: WaftViewId, cmd: WindowCmd) {
        let Some(w) = self.platform.view(id).and_then(|v| v.window()) else {
            return;
        };
        match cmd {
            WindowCmd::SetFrame(rect) => w.set_frame(to_waft_rect(rect), None),
            WindowCmd::SetTitle(title) => {
                self.hub.set_window_title(id, title.clone());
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

    fn handle_close_app_windows(&self, app_id: &str) {
        let ids: Vec<WaftViewId> = self
            .views
            .iter()
            .filter_map(|(&id, tracked)| (tracked.app_id == app_id).then_some(id))
            .collect();
        for id in ids {
            if let Some(w) = self.platform.view(id).and_then(|v| v.window()) {
                w.close();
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
    fn wake(&mut self, elapsed: Duration) {
        self.drain_commands();
        self.tasks.poll_all();
        if let Some(shell) = &mut self.shell {
            shell.wake(elapsed);
        }
    }

    fn frame(&mut self, views: &[WaftViewId], frame: Frame) {
        let timestamp_ns = frame.elapsed.as_nanos() as u64;
        let mut shell_views = Vec::new();
        for &id in views {
            if let Some(tracked) = self.views.get(&id) {
                let _ = tracked.events_tx.send(ViewEvent::Frame { timestamp_ns });
            } else {
                shell_views.push(id);
            }
        }
        if !shell_views.is_empty()
            && let Some(shell) = &mut self.shell
        {
            shell.frame(&shell_views, frame);
        }
    }

    fn view_added(&mut self, id: WaftViewId) {
        let Some(waft_view) = self.platform.view(id) else {
            return;
        };
        let pending = waft_view
            .request_id()
            .and_then(|req| self.pending.remove(&req));
        let Some(pending) = pending else {
            if let Some(shell) = &mut self.shell {
                shell.view_added(id);
            }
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
                app_id: pending.app_id.clone(),
                events_tx,
                metrics: metrics.clone(),
                window_caches,
            },
        );
        self.focused_view = Some(id);
        self.hub
            .register_window(id, pending.app_id.clone(), pending.title, pending.visible);

        let view: Arc<dyn View> = Arc::new(WaftView::new(
            id,
            pending.request_id,
            pending.initial_data,
            metrics,
            surface,
            window,
            events_rx,
            self.bridge.clone(),
        ));
        self.hub.state_for(&pending.app_id).add_view(view);
    }

    fn view_request_failed(&mut self, request: WaftRequestId, error: waft_embedder::ViewError) {
        if let Some(pending) = self.pending.remove(&request) {
            self.hub
                .state_for(&pending.app_id)
                .fail_request(pending.request_id, ViewError::Failed(error.to_string()));
        } else if let Some(shell) = &mut self.shell {
            shell.view_request_failed(request, error);
        }
    }

    fn view_metrics_changed(&mut self, id: WaftViewId) {
        if let Some(tracked) = self.views.get(&id) {
            if let Some(waft_view) = self.platform.view(id) {
                let metrics = from_waft_metrics(waft_view.metrics());
                *tracked.metrics.lock().unwrap_or_else(|p| p.into_inner()) = metrics;
                Self::refresh_window_caches(&waft_view, &tracked.window_caches);
                let _ = tracked.events_tx.send(ViewEvent::Metrics(metrics));
            }
        } else if let Some(shell) = &mut self.shell {
            shell.view_metrics_changed(id);
        }
    }

    fn view_removed(&mut self, id: WaftViewId) {
        if self.focused_view == Some(id) {
            self.focused_view = None;
        }
        if let Some(tracked) = self.views.remove(&id) {
            self.hub.unregister_window(id);
            self.hub
                .state_for(&tracked.app_id)
                .remove_view(ViewId::new(id.0));
        } else if let Some(shell) = &mut self.shell {
            shell.view_removed(id);
        }
    }

    fn screens_changed(&mut self) {
        self.screens.update(snapshot_screens(&self.platform));
        if let Some(shell) = &mut self.shell {
            shell.screens_changed();
        }
    }

    fn platform_brightness_changed(&mut self) {
        self.system
            .update_brightness(self.platform.platform_brightness());
        if let Some(shell) = &mut self.shell {
            shell.platform_brightness_changed();
        }
    }

    fn locales_changed(&mut self) {
        self.system.update_locales(self.platform.locales());
        if let Some(shell) = &mut self.shell {
            shell.locales_changed();
        }
    }

    fn clipboard_changed(&mut self) {
        self.clipboard.notify_changed();
        if let Some(shell) = &mut self.shell {
            shell.clipboard_changed();
        }
    }

    fn view_focus_changed(&mut self, event: ViewFocusEvent) {
        let focused = event.state == ViewFocusState::Focused;
        if focused {
            self.focused_view = Some(event.view_id);
        } else if self.focused_view == Some(event.view_id) {
            self.focused_view = None;
        }
        if let Some(tracked) = self.views.get(&event.view_id) {
            self.hub.set_window_focus(event.view_id, focused);
            let _ = tracked.events_tx.send(ViewEvent::Focus(focused));
        } else if let Some(shell) = &mut self.shell {
            shell.view_focus_changed(event);
        }
    }

    fn pointer_reports(&mut self, reports: Vec<PointerReport>) {
        let mut shell_reports = Vec::new();
        for report in reports {
            if let Some(tracked) = self.views.get(&report.view_id) {
                let scale = tracked
                    .metrics
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .scale
                    .max(1.0);
                if let Some(ev) = from_waft_pointer(report, scale) {
                    let _ = tracked.events_tx.send(ViewEvent::Pointer(ev));
                }
            } else {
                shell_reports.push(report);
            }
        }
        if !shell_reports.is_empty()
            && let Some(shell) = &mut self.shell
        {
            shell.pointer_reports(shell_reports);
        }
    }

    fn key_data(&mut self, data: KeyData) -> bool {
        let guest_target = self
            .focused_view
            .filter(|id| self.views.contains_key(id))
            .or_else(|| {
                self.shell
                    .is_none()
                    .then(|| self.views.keys().next().copied())
                    .flatten()
            });
        if let Some(target) = guest_target
            && let Some(tracked) = self.views.get(&target)
        {
            let _ = tracked.events_tx.send(ViewEvent::Key(from_waft_key(data)));
            return true;
        }
        if let Some(shell) = &mut self.shell {
            return shell.key_data(data);
        }
        false
    }

    fn view_close_requested(&mut self, view: WaftViewId) {
        if let Some(tracked) = self.views.get(&view) {
            let _ = tracked.events_tx.send(ViewEvent::CloseRequested);
        } else if let Some(shell) = &mut self.shell {
            shell.view_close_requested(view);
        }
    }

    fn window_changed(&mut self, view: WaftViewId) {
        if let Some(tracked) = self.views.get(&view) {
            if let Some(waft_view) = self.platform.view(view) {
                Self::refresh_window_caches(&waft_view, &tracked.window_caches);
                let _ = tracked.events_tx.send(ViewEvent::WindowChanged);
            }
        } else if let Some(shell) = &mut self.shell {
            shell.window_changed(view);
        }
    }

    fn drag_report(&mut self, report: DragReport) {
        if !self.views.contains_key(&report.view_id)
            && let Some(shell) = &mut self.shell
        {
            shell.drag_report(report);
        }
    }

    fn clipboard_event(&mut self, view: WaftViewId, event: ClipboardEvent) {
        if !self.views.contains_key(&view)
            && let Some(shell) = &mut self.shell
        {
            shell.clipboard_event(view, event);
        }
    }

    fn edit_command(&mut self, view: WaftViewId, command: EditCommand) {
        if !self.views.contains_key(&view)
            && let Some(shell) = &mut self.shell
        {
            shell.edit_command(view, command);
        }
    }

    fn request_app_exit(&mut self, reply: AppExitReply) {
        if let Some(shell) = &mut self.shell {
            shell.request_app_exit(reply);
        }
    }

    fn app_lifecycle_state_changed(&mut self, state: AppLifecycleState) {
        if let Some(shell) = &mut self.shell {
            shell.app_lifecycle_state_changed(state);
        }
    }

    fn text_input_editing_value(&mut self, view: WaftViewId, value: TextEditingValue) {
        if !self.views.contains_key(&view)
            && let Some(shell) = &mut self.shell
        {
            shell.text_input_editing_value(view, value);
        }
    }

    fn text_input_action(&mut self, view: WaftViewId, action: TextInputAction) {
        if !self.views.contains_key(&view)
            && let Some(shell) = &mut self.shell
        {
            shell.text_input_action(view, action);
        }
    }

    fn text_input_closed(&mut self, view: WaftViewId) {
        if !self.views.contains_key(&view)
            && let Some(shell) = &mut self.shell
        {
            shell.text_input_closed(view);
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
