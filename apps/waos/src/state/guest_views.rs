//! Reactive `Entity<GuestViews>` owning the lifecycle of guest views inside `waft::Shell`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use waft::{
    App, AppLifecycleState, CompositionLayer, Context, Entity, FrameCallback, SchedulerBinding,
    ViewFocusEvent, ViewId as WaftViewId, ViewRef, WidgetsBinding, WidgetsBindingObserver,
};
use waft_embedder::{RequestId as WaftRequestId, ViewError as WaftViewError, ViewFocusState};
use waft_services::{SystemMouseCursor, SystemMouseCursors};
use waos_cap_clocks::{HostClock, MonotonicClock};
use waos_cap_gpu::Gpu;
use waos_cap_lifecycle::{LifecycleRegistry, Presence};
use waos_cap_views::{
    Insets, RequestId, View, ViewConfig, ViewError, ViewEvent, ViewId, ViewMetrics, Window,
};

use crate::host::{
    CompositionSurfaceTarget, GuestViewCmd, InputClocks, InputRouter, PointerIdAllocator,
    TextInputCmd, WaftDisplayHub, WaftView, WaftWindow, WindowCaches, WindowCmd, decode_icon_image,
    from_waft_metrics, from_waft_rect, snapshot_screens, to_waft_rect, to_waft_size,
    to_waft_window_config,
};

use crate::logic::deck::{DeckMode, DeckPage, TabEntry, tab_page_metrics_with_padding};
use crate::logic::placement::{LaunchContainer, PlacementPolicy, WindowRestoration};
use crate::state::deck::DeckState;
use crate::state::launcher::LauncherState;
use crate::state::lifecycle::AppLifecycleCoordinator;

/// View tag identifying the single Safari-style Deck window in `--phone` / iOS mode.
pub const DECK_VIEW_TAG: &str = "waos:deck";

/// Non-colliding base ID for embedded guest views that do not own an OS window.
const EMBEDDED_VIEW_ID_BASE: u64 = 1 << 62;

/// Grace window given to a mobile app to exit cleanly after the user dismisses its last tab/card.
const MOBILE_CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewHost {
    Window,
    Embedded,
}

/// Snapshot handed to `ui::guest::ProgramCanvas` for one live guest view.
#[derive(Clone)]
pub struct GuestViewHandle {
    pub view_id: WaftViewId,
    pub layer: Arc<dyn CompositionLayer>,
    pub cursor: SystemMouseCursor,
    pub input: Arc<InputRouter>,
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
    host: ViewHost,
    layer: Arc<dyn CompositionLayer>,
    cursor: SystemMouseCursor,
    handles_back: bool,
    focused: bool,
    frame_pending_while_hidden: bool,
    events_tx: mpsc::UnboundedSender<ViewEvent>,
    input: Arc<InputRouter>,
    text_input_tx: mpsc::UnboundedSender<TextInputCmd>,
    text_input_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<TextInputCmd>>>>,
    metrics: Arc<Mutex<ViewMetrics>>,
    window_caches: WindowCaches,
    frame_scheduled: Arc<AtomicBool>,
}

/// Waft entity tracking all pending and active guest views and driving `ProgramCanvas` rebuilds.
pub struct GuestViews {
    gpu: Arc<Gpu>,
    lifecycle: AppLifecycleCoordinator,
    clock: Arc<HostClock>,
    input_clocks: Arc<InputClocks>,
    pointer_allocators: HashMap<String, Arc<PointerIdAllocator>>,
    hub: Arc<WaftDisplayHub>,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    policy: PlacementPolicy,
    deck: Option<Entity<DeckState>>,
    deck_host_focused: bool,
    launcher: Option<Entity<LauncherState>>,
    next_embedded_id: u64,
    pending: HashMap<WaftRequestId, PendingGuestView>,
    active: HashMap<WaftViewId, ActiveGuestView>,
    /// Android Recents task views restored by the OS waiting for their relaunched app's first
    /// `request_view` call.
    restored_views: HashMap<String, ViewRef>,
}

/// Startup inputs for [`GuestViews::start`].
pub struct GuestViewsConfig {
    pub gpu: Arc<Gpu>,
    pub lifecycle_registry: Arc<LifecycleRegistry>,
    pub runtime: tokio::runtime::Handle,
    pub clock: Arc<HostClock>,
    pub hub: Arc<WaftDisplayHub>,
    pub view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    pub view_rx: mpsc::UnboundedReceiver<GuestViewCmd>,
    pub policy: PlacementPolicy,
    pub deck: Option<Entity<DeckState>>,
}

impl GuestViews {
    /// Creates `Entity<GuestViews>`, registers its `WidgetsBindingObserver`, and starts its
    /// `app.spawn` loop consuming [`GuestViewCmd`].
    pub fn start(app: &mut App, config: GuestViewsConfig) -> Entity<Self> {
        let GuestViewsConfig {
            gpu,
            lifecycle_registry,
            runtime,
            clock,
            hub,
            view_tx,
            mut view_rx,
            policy,
            deck,
        } = config;
        let entity = app.new_entity(|cx| {
            if let Some(deck_entity) = &deck {
                cx.observe(deck_entity, |views: &mut Self, _deck, cx| {
                    views.refresh_all_lifecycles(cx);
                })
                .detach();
            }
            Self {
                gpu: gpu.clone(),
                lifecycle: AppLifecycleCoordinator::new(gpu, lifecycle_registry, runtime),
                input_clocks: Arc::new(InputClocks::new(clock.clone())),
                clock,
                pointer_allocators: HashMap::new(),
                hub: hub.clone(),
                view_tx,
                policy,
                deck,
                deck_host_focused: true,
                launcher: None,
                next_embedded_id: EMBEDDED_VIEW_ID_BASE,
                pending: HashMap::new(),
                active: HashMap::new(),
                restored_views: HashMap::new(),
            }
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

    /// Attaches [`LauncherState`] so native window/task requests carry app titles & icons and
    /// Android Recents-restored task cards automatically relaunch their apps.
    pub fn attach_launcher(&mut self, launcher: Entity<LauncherState>, cx: &mut Context<Self>) {
        self.launcher = Some(launcher);
        let existing: Vec<ViewRef> = cx.platform().views();
        for view in existing {
            self.handle_restored_task_view(&view, cx);
        }
    }

    /// Returns the app ID owning `view_id` if active.
    pub fn app_id_for(&self, view_id: WaftViewId) -> Option<&str> {
        self.active.get(&view_id).map(|v| v.app_id.as_str())
    }

    /// Returns whether `app_id` currently owns at least one standalone native OS window / Android
    /// Task (as opposed to an embedded Deck tab).
    pub fn has_native_window_for(&self, app_id: &str) -> bool {
        self.active
            .values()
            .any(|v| v.host == ViewHost::Window && v.app_id == app_id)
    }

    /// Returns the canvas handle for `view_id` if it belongs to a WaOS guest app.
    pub fn canvas(&self, view_id: WaftViewId) -> Option<GuestViewHandle> {
        let v = self.active.get(&view_id)?;
        Some(GuestViewHandle {
            view_id,
            layer: v.layer.clone(),
            cursor: v.cursor,
            input: v.input.clone(),
            metrics: v.metrics.clone(),
            text_input_rx: v.text_input_rx.clone(),
        })
    }

    fn pointer_allocator_for(&mut self, app_id: &str) -> Arc<PointerIdAllocator> {
        self.pointer_allocators
            .entry(app_id.to_owned())
            .or_insert_with(|| Arc::new(PointerIdAllocator::new()))
            .clone()
    }

    pub fn is_guest_view(&self, view_id: WaftViewId) -> bool {
        self.active
            .get(&view_id)
            .is_some_and(|v| v.host == ViewHost::Window)
    }

    /// Closes an embedded Deck tab view initiated by the user in the Deck UI.
    pub fn close_tab(&mut self, view_id: WaftViewId, cx: &mut Context<Self>) {
        self.close_embedded_view(view_id, cx);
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
            GuestViewCmd::SetHandlesBack(id, handles) => self.set_handles_back(id, handles),
            GuestViewCmd::TextInput(id, cmd) => {
                if let Some(tracked) = self.active.get(&id) {
                    let _ = tracked.text_input_tx.send(cmd);
                }
            }
            GuestViewCmd::Window(id, cmd) => self.handle_window_cmd(id, cmd, cx),
            GuestViewCmd::FocusView(id) => self.focus_view(id, cx),
            GuestViewCmd::CloseView(id) => self.close_view(id, cx),
            GuestViewCmd::CloseAppWindows(app_id) => self.close_app_windows(&app_id, cx),
        }
    }

    fn handle_window_cmd(&mut self, id: WaftViewId, cmd: WindowCmd, cx: &mut Context<Self>) {
        let Some(w) = cx.platform().view(id).and_then(|v| v.window()) else {
            return;
        };
        let mut refresh = false;
        match cmd {
            WindowCmd::SetFrame(frame) => w.set_frame(to_waft_rect(frame), None),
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
            WindowCmd::Show => {
                w.show();
                refresh = true;
            }
            WindowCmd::Hide => {
                w.hide();
                refresh = true;
            }
            WindowCmd::Close => w.close(),
            WindowCmd::Drag => w.drag(),
            WindowCmd::SetMaximized(maximized) => w.set_maximized(maximized),
            WindowCmd::SetMinimized(minimized) => {
                w.set_minimized(minimized);
                refresh = true;
            }
            WindowCmd::SetFullscreen { fullscreen, screen } => {
                w.set_fullscreen(fullscreen, screen.map(|s| waft_embedder::ScreenId(s.raw())));
                refresh = true;
            }
            WindowCmd::Activate => {
                w.show();
                w.activate();
                refresh = true;
            }
        }
        if refresh {
            self.refresh_all_lifecycles(cx);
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
        let surface = crate::os::hardware_buffer_allocator(&platform).map(|allocator| {
            Arc::new(CompositionSurfaceTarget::new(
                self.gpu.clone(),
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
        let initial_data = config.initial_data;

        if self.policy.container_for(&app_id) == LaunchContainer::Tab
            && let Some(deck) = self.deck.clone()
        {
            self.open_embedded_tab(
                app_id,
                request_id,
                title,
                initial_data,
                layer,
                surface,
                deck,
                cx,
            );
            return;
        }

        let pending = PendingGuestView {
            app_id: app_id.clone(),
            request_id,
            title: title.clone(),
            initial_data: initial_data.clone(),
            visible,
            layer,
            surface,
        };

        // If Android restored this app's Recents card before launching the app, bind directly
        // onto that existing Activity view instead of spawning a duplicate task.
        if let Some(restored_view) = self.restored_views.remove(&app_id) {
            if let Some(w) = restored_view.window() {
                if !title.is_empty() {
                    w.set_title(&title);
                }
                if let Some(icon) = self.resolve_app_icon(&app_id, cx) {
                    w.set_icon(Some(&icon));
                }
            }
            self.bind_native_view(&restored_view, pending, cx);
            return;
        }

        let mut waft_cfg = to_waft_window_config(config.window);
        if waft_cfg.title.is_empty()
            && let Some(name) = self.resolve_app_name(&app_id, cx)
        {
            waft_cfg.title = name;
        }
        if waft_cfg.icon.is_none() {
            waft_cfg.icon = self.resolve_app_icon(&app_id, cx);
        }

        let is_first =
            !self.has_views_for(&app_id) && !self.pending.values().any(|p| p.app_id == app_id);
        let request_tag = initial_data
            .clone()
            .or_else(|| Some(WindowRestoration::encode(&app_id, is_first)));

        match platform.request_view(waft_cfg, request_tag) {
            Ok(waft_req) => {
                self.pending.insert(waft_req, pending);
            }
            Err(err) => {
                self.hub
                    .state_for(&app_id)
                    .fail_request(request_id, ViewError::Failed(err.to_string()));
            }
        }
    }

    fn resolve_app_icon(
        &self,
        app_id: &str,
        cx: &Context<Self>,
    ) -> Option<waft_embedder::IconImage> {
        let bytes = self.launcher.as_ref()?.read(cx).icon_for(app_id)?;
        decode_icon_image(&bytes)
    }

    fn resolve_app_name(&self, app_id: &str, cx: &Context<Self>) -> Option<String> {
        self.launcher.as_ref()?.read(cx).display_name_for(app_id)
    }

    fn handle_restored_task_view(&mut self, waft_view: &ViewRef, cx: &mut Context<Self>) -> bool {
        if waft_view.request_id().is_some() || self.active.contains_key(&waft_view.id()) {
            return false;
        }
        let Some(restored) = waft_view
            .initial_data()
            .as_deref()
            .and_then(WindowRestoration::parse)
        else {
            return false;
        };
        if !restored.is_primary {
            if let Some(window) = waft_view.window() {
                window.close();
            }
            return true;
        }
        if let Some(launcher) = self.launcher.clone() {
            let app_id = restored.app_id;
            self.restored_views
                .insert(app_id.clone(), Rc::clone(waft_view));
            launcher.update(cx, |s, cx| s.launch_or_focus(app_id, cx));
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn open_embedded_tab(
        &mut self,
        app_id: String,
        request_id: RequestId,
        title: String,
        initial_data: Option<String>,
        layer: Arc<dyn CompositionLayer>,
        surface: Option<Arc<CompositionSurfaceTarget>>,
        deck: Entity<DeckState>,
        cx: &mut Context<Self>,
    ) {
        let id = WaftViewId(self.next_embedded_id);
        self.next_embedded_id += 1;

        let initial_metrics = deck.read(cx).page_metrics();
        let metrics = Arc::new(Mutex::new(initial_metrics));
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let events_taken = Arc::new(AtomicBool::new(false));
        let pointer_ids = self.pointer_allocator_for(&app_id);
        let input = Arc::new(InputRouter::new(
            events_tx.clone(),
            events_taken.clone(),
            self.input_clocks.clone(),
            pointer_ids,
        ));
        let (text_input_tx, text_input_rx) = mpsc::unbounded_channel();

        self.active.insert(
            id,
            ActiveGuestView {
                app_id: app_id.clone(),
                host: ViewHost::Embedded,
                layer,
                cursor: SystemMouseCursors::BASIC,
                handles_back: false,
                focused: true,
                frame_pending_while_hidden: false,
                events_tx,
                input,
                text_input_tx,
                text_input_rx: Arc::new(Mutex::new(Some(text_input_rx))),
                metrics: metrics.clone(),
                window_caches: WindowCaches::new(Default::default(), false, false),
                frame_scheduled: Arc::new(AtomicBool::new(false)),
            },
        );
        self.hub
            .register_window(id, app_id.clone(), title.clone(), true);

        let view: Arc<dyn View> = Arc::new(WaftView::new(
            id,
            request_id,
            initial_data,
            metrics,
            surface,
            None,
            events_rx,
            events_taken,
            self.view_tx.clone(),
        ));
        self.hub.state_for(&app_id).add_view(view);
        deck.update(cx, |d, cx| {
            d.open_tab(
                TabEntry {
                    view_id: id,
                    app_id,
                    title,
                },
                cx,
            );
        });
        self.refresh_all_lifecycles(cx);
        cx.notify();
    }

    fn on_view_added(&mut self, waft_view: &ViewRef, cx: &mut Context<Self>) {
        if let Some(deck) = self.deck.clone() {
            let is_tagged_deck = waft_view.initial_data().as_deref() == Some(DECK_VIEW_TAG);
            let is_implicit_primary = waft_view.initial_data().is_none()
                && waft_view.request_id().is_none()
                && deck.read(cx).host_view_id().is_none();
            if is_tagged_deck || is_implicit_primary {
                let page_metrics = deck_metrics_from_waft(waft_view);
                deck.update(cx, |d, _| d.set_host_view(waft_view.id(), page_metrics));
                self.push_embedded_metrics(page_metrics);
                return;
            }
        }

        let Some(pending) = waft_view
            .request_id()
            .and_then(|req| self.pending.remove(&req))
        else {
            self.handle_restored_task_view(waft_view, cx);
            return;
        };

        self.bind_native_view(waft_view, pending, cx);
    }

    fn bind_native_view(
        &mut self,
        waft_view: &ViewRef,
        pending: PendingGuestView,
        cx: &mut Context<Self>,
    ) {
        let id = waft_view.id();
        let metrics = Arc::new(Mutex::new(guest_window_metrics_from_waft(waft_view)));
        let window_caches = snapshot_window_caches(waft_view);
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let events_taken = Arc::new(AtomicBool::new(false));
        let pointer_ids = self.pointer_allocator_for(&pending.app_id);
        let input = Arc::new(InputRouter::new(
            events_tx.clone(),
            events_taken.clone(),
            self.input_clocks.clone(),
            pointer_ids,
        ));
        let (text_input_tx, text_input_rx) = mpsc::unbounded_channel();
        let window: Option<Arc<dyn Window>> = waft_view.window().map(|_| {
            Arc::new(WaftWindow::new(
                id,
                self.hub.clone(),
                window_caches.clone(),
                self.view_tx.clone(),
            )) as Arc<dyn Window>
        });

        self.active.insert(
            id,
            ActiveGuestView {
                app_id: pending.app_id.clone(),
                host: ViewHost::Window,
                layer: pending.layer,
                cursor: SystemMouseCursors::BASIC,
                handles_back: false,
                focused: true,
                frame_pending_while_hidden: false,
                events_tx,
                input,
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
            events_taken,
            self.view_tx.clone(),
        ));
        self.hub.state_for(&pending.app_id).add_view(view);
        self.refresh_all_lifecycles(cx);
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
        self.restored_views.retain(|_, view| view.id() != id);
        if let Some(removed) = self.active.remove(&id) {
            removed.input.detach();
            self.lifecycle.pulse_request_lease(&removed.app_id);
            self.hub.unregister_window(id);
            self.hub
                .state_for(&removed.app_id)
                .remove_view(ViewId::new(id.0));
            if !self.has_views_for(&removed.app_id) {
                self.pointer_allocators.remove(&removed.app_id);
                self.policy.release_app(&removed.app_id);
                self.lifecycle.notify_views_cleared(&removed.app_id);
                if cfg!(target_os = "android")
                    && let Some(launcher) = &self.launcher
                {
                    launcher
                        .read(cx)
                        .stop_if_unresponsive(&removed.app_id, MOBILE_CLOSE_GRACE);
                }
            }
            self.refresh_all_lifecycles(cx);
            cx.notify();
        }
    }

    fn on_metrics_changed(&mut self, cx: &mut Context<Self>) {
        let platform = cx.platform();
        let mut next_deck_metrics = None;
        if let Some(deck) = self.deck.clone()
            && let Some(host_id) = deck.read(cx).host_view_id()
            && let Some(host_view) = platform.view(host_id)
        {
            let m = deck_metrics_from_waft(&host_view);
            let changed = deck.update(cx, |d, _| d.update_page_metrics(m));
            if changed {
                next_deck_metrics = Some(m);
            }
        }
        if let Some(metrics) = next_deck_metrics {
            self.push_embedded_metrics(metrics);
        }

        for (&id, tracked) in &mut self.active {
            if tracked.host != ViewHost::Window {
                continue;
            }
            let Some(waft_view) = platform.view(id) else {
                continue;
            };
            let next_metrics = guest_window_metrics_from_waft(&waft_view);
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
        self.refresh_all_lifecycles(cx);
    }

    fn push_embedded_metrics(&self, next_metrics: ViewMetrics) {
        for tracked in self.active.values() {
            if tracked.host != ViewHost::Embedded {
                continue;
            }
            let changed = {
                let mut guard = tracked.metrics.lock().unwrap_or_else(|p| p.into_inner());
                let changed = *guard != next_metrics;
                *guard = next_metrics;
                changed
            };
            if changed {
                let _ = tracked.events_tx.send(ViewEvent::Metrics(next_metrics));
            }
        }
    }

    fn on_view_close_requested(&self, id: WaftViewId) -> bool {
        let Some(tracked) = self.active.get(&id) else {
            return false;
        };
        self.lifecycle.pulse_request_lease(&tracked.app_id);
        let _ = tracked.events_tx.send(ViewEvent::CloseRequested);
        true
    }

    fn on_view_focus_changed(&mut self, event: ViewFocusEvent, cx: &mut Context<Self>) {
        let focused = event.state == ViewFocusState::Focused;
        if let Some(deck) = &self.deck
            && deck.read(cx).host_view_id() == Some(event.view_id)
        {
            self.deck_host_focused = focused;
        }
        if let Some(tracked) = self.active.get_mut(&event.view_id) {
            tracked.focused = focused;
        }
        self.refresh_all_lifecycles(cx);
    }

    fn on_app_lifecycle_changed(&mut self, state: AppLifecycleState, cx: &mut Context<Self>) {
        if self.lifecycle.on_host_lifecycle_changed(state) {
            self.refresh_all_lifecycles(cx);
        }
    }

    fn view_presence(
        &self,
        id: WaftViewId,
        tracked: &ActiveGuestView,
        cx: &Context<Self>,
    ) -> Presence {
        match tracked.host {
            ViewHost::Embedded => {
                let on_screen = self.deck.as_ref().is_some_and(|deck| {
                    let model = deck.read(cx).model();
                    model.mode == DeckMode::Page && model.active == DeckPage::Tab(id)
                });
                Presence {
                    on_screen,
                    occluded: false,
                    focused: on_screen && self.deck_host_focused,
                }
            }
            ViewHost::Window => {
                let (minimized, occluded) = cx
                    .platform()
                    .view(id)
                    .and_then(|v| v.window())
                    .map(|w| (w.is_minimized(), w.is_occluded()))
                    .unwrap_or((false, false));
                Presence {
                    on_screen: !minimized,
                    occluded,
                    focused: tracked.focused,
                }
            }
        }
    }

    fn is_view_visible(
        &self,
        id: WaftViewId,
        tracked: &ActiveGuestView,
        cx: &Context<Self>,
    ) -> bool {
        !self.lifecycle.is_host_suspended() && self.view_presence(id, tracked, cx).in_sight()
    }

    fn refresh_all_lifecycles(&mut self, cx: &mut Context<Self>) {
        let mut by_app: HashMap<String, Vec<Presence>> = HashMap::new();
        let mut wake_frames: Vec<WaftViewId> = Vec::new();
        let host_suspended = self.lifecycle.is_host_suspended();

        for (&id, tracked) in &self.active {
            let presence = self.view_presence(id, tracked, cx);
            by_app
                .entry(tracked.app_id.clone())
                .or_default()
                .push(presence);
            if !host_suspended && presence.in_sight() && tracked.frame_pending_while_hidden {
                wake_frames.push(id);
            }
        }

        self.lifecycle.sync_app_presences(by_app);

        for id in wake_frames {
            if let Some(tracked) = self.active.get_mut(&id) {
                tracked.frame_pending_while_hidden = false;
            }
            self.schedule_guest_frame(id, cx);
        }
    }

    fn schedule_guest_frame(&mut self, id: WaftViewId, cx: &mut Context<Self>) {
        let visible = match self.active.get(&id) {
            Some(tracked) => self.is_view_visible(id, tracked, cx),
            None => return,
        };
        let Some(tracked) = self.active.get_mut(&id) else {
            return;
        };
        if !visible {
            tracked.frame_pending_while_hidden = true;
            return;
        }
        tracked.frame_pending_while_hidden = false;
        if tracked
            .frame_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let target_view = match tracked.host {
            ViewHost::Window => Some(id),
            ViewHost::Embedded => self.deck.as_ref().and_then(|d| d.read(cx).host_view_id()),
        };
        let tx = tracked.events_tx.clone();
        let flag = tracked.frame_scheduled.clone();
        let clock = self.clock.clone();
        SchedulerBinding::schedule_frame_callback(
            cx,
            FrameCallback::new(move |_app, _ts| {
                flag.store(false, Ordering::Release);
                let _ = tx.send(ViewEvent::Frame {
                    timestamp_ns: clock.now_nanos(),
                });
            }),
            target_view,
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

    fn set_handles_back(&mut self, id: WaftViewId, handles: bool) {
        if let Some(tracked) = self.active.get_mut(&id) {
            tracked.handles_back = handles;
        }
    }

    fn on_pop_route(&mut self, id: WaftViewId, cx: &mut Context<Self>) -> bool {
        if let Some(tracked) = self.active.get(&id) {
            // Forward Back to guests that declared `set_handles_back(true)` (e.g. a Waft
            // `Navigator` with routes to pop). At root (`handles_back == false`), deliver
            // `CloseRequested` on Android multi-task activities so the guest closes via
            // `TaskWindow::close()` (`finishAndRemoveTask`) rather than leaving a dead task card
            // behind in Recents via bare `Activity.finish()`.
            self.lifecycle.pulse_request_lease(&tracked.app_id);
            let event = if tracked.handles_back {
                ViewEvent::PopRoute
            } else {
                ViewEvent::CloseRequested
            };
            let _ = tracked.events_tx.send(event);
            return true;
        }

        if let Some(deck) = self.deck.clone()
            && deck.read(cx).host_view_id() == Some(id)
        {
            let model = deck.read(cx).model().clone();
            if model.mode == DeckMode::Overview {
                deck.update(cx, |d, cx| d.close_overview(cx));
                return true;
            }
            if let DeckPage::Tab(tab_id) = model.active {
                if let Some(tab) = self.active.get(&tab_id)
                    && tab.handles_back
                {
                    self.lifecycle.pulse_request_lease(&tab.app_id);
                    let _ = tab.events_tx.send(ViewEvent::PopRoute);
                    return true;
                }
                deck.update(cx, |d, cx| d.select_page(DeckPage::Home, cx));
                return true;
            }
        }

        false
    }

    fn focus_view(&mut self, id: WaftViewId, cx: &mut Context<Self>) {
        let Some(host) = self.active.get(&id).map(|v| v.host) else {
            return;
        };
        match host {
            ViewHost::Window => {
                if let Some(w) = cx.platform().view(id).and_then(|v| v.window()) {
                    w.show();
                    w.activate();
                }
                self.refresh_all_lifecycles(cx);
            }
            ViewHost::Embedded => {
                if let Some(deck) = self.deck.clone() {
                    let host_id = deck.read(cx).host_view_id();
                    deck.update(cx, |d, cx| d.focus_tab(id, cx));
                    if let Some(w) = host_id.and_then(|hid| cx.platform().view(hid)?.window()) {
                        w.show();
                        w.activate();
                    }
                }
            }
        }
    }

    fn close_view(&mut self, id: WaftViewId, cx: &mut Context<Self>) {
        let Some(host) = self.active.get(&id).map(|v| v.host) else {
            return;
        };
        match host {
            ViewHost::Window => {
                if let Some(w) = cx.platform().view(id).and_then(|v| v.window()) {
                    w.close();
                }
            }
            ViewHost::Embedded => self.close_embedded_view(id, cx),
        }
    }

    fn close_embedded_view(&mut self, id: WaftViewId, cx: &mut Context<Self>) {
        let Some(removed) = self.active.remove(&id) else {
            return;
        };
        removed.input.detach();
        self.lifecycle.pulse_request_lease(&removed.app_id);
        let _ = removed.events_tx.send(ViewEvent::CloseRequested);
        self.hub.unregister_window(id);
        self.hub
            .state_for(&removed.app_id)
            .remove_view(ViewId::new(id.0));
        if let Some(deck) = self.deck.clone() {
            deck.update(cx, |d, cx| d.remove_tab(id, cx));
        }
        if !self.has_views_for(&removed.app_id) {
            self.pointer_allocators.remove(&removed.app_id);
            self.policy.release_app(&removed.app_id);
            self.lifecycle.notify_views_cleared(&removed.app_id);
            if let Some(launcher) = &self.launcher {
                launcher
                    .read(cx)
                    .stop_if_unresponsive(&removed.app_id, MOBILE_CLOSE_GRACE);
            }
        }
        self.refresh_all_lifecycles(cx);
        cx.notify();
    }

    fn close_app_windows(&mut self, app_id: &str, cx: &mut Context<Self>) {
        let targets: Vec<(WaftViewId, ViewHost)> = self
            .active
            .iter()
            .filter_map(|(&id, tracked)| (tracked.app_id == app_id).then_some((id, tracked.host)))
            .collect();
        for (id, host) in targets {
            match host {
                ViewHost::Window => {
                    if let Some(w) = cx.platform().view(id).and_then(|v| v.window()) {
                        w.close();
                    }
                }
                ViewHost::Embedded => self.close_embedded_view(id, cx),
            }
        }
    }

    fn has_views_for(&self, app_id: &str) -> bool {
        self.active.values().any(|v| v.app_id == app_id)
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

    fn did_change_view_focus(&self, app: &mut App, event: ViewFocusEvent) {
        self.hub
            .set_window_focus(event.view_id, event.state == ViewFocusState::Focused);
        self.guest_views
            .update(app, |views, cx| views.on_view_focus_changed(event, cx));
    }

    fn did_change_app_lifecycle_state(&self, app: &mut App, state: AppLifecycleState) {
        self.guest_views
            .update(app, |views, cx| views.on_app_lifecycle_changed(state, cx));
    }

    fn did_request_view_close(&self, app: &mut App, view: WaftViewId) -> bool {
        self.guest_views.read(app).on_view_close_requested(view)
    }

    fn did_pop_route(&self, app: &mut App, view: WaftViewId) -> bool {
        self.guest_views
            .update(app, |views, cx| views.on_pop_route(view, cx))
    }
}

/// Physical metrics for a standalone native guest window.
///
/// Standalone mobile activities (Android) and desktop windows alike render edge-to-edge and
/// forward real system-bar `padding` and keyboard `view_insets` so guest frameworks handle safe
/// areas uniformly across iOS and Android.
fn guest_window_metrics_from_waft(waft_view: &ViewRef) -> ViewMetrics {
    from_waft_metrics(waft_view.metrics())
}

pub(crate) fn deck_metrics_from_waft(waft_view: &ViewRef) -> ViewMetrics {
    let raw = from_waft_metrics(waft_view.metrics());
    let scale = raw.scale.max(1.0);
    let logical_w = f64::from(raw.width) / scale;
    let logical_h = f64::from(raw.height) / scale;
    let logical_padding = Insets {
        top: raw.padding.top / scale,
        right: raw.padding.right / scale,
        bottom: raw.padding.bottom / scale,
        left: raw.padding.left / scale,
    };
    let mut metrics = tab_page_metrics_with_padding(logical_w, logical_h, scale, logical_padding);
    let bottom_bar_px = (crate::logic::deck::DECK_BAR_HEIGHT + logical_padding.bottom) * scale;
    metrics.view_insets = Insets {
        top: raw.view_insets.top,
        right: raw.view_insets.right,
        bottom: (raw.view_insets.bottom - bottom_bar_px).max(0.0),
        left: raw.view_insets.left,
    };
    metrics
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
