//! Reactive `Entity<GuestViews>` owning the placement and lifecycle of guest views inside
//! `waft::Shell`.
//!
//! Logical view identity (`waos_cap_views::ViewId`), event queues, [`InputRouter`]s, and per-view
//! [`FrameScheduler`]s live in the `Send + Sync` [`ViewRegistry`]; this entity owns main-thread
//! placement (mapping logical `ViewId`s to Waft native `WaftViewId` windows or embedded Deck tabs),
//! pushes authoritative visibility/occlusion/screen changes into each [`ViewRecord`], and drives
//! [`AppLifecycleCoordinator`].
//!
//! A view the platform adds is handled by what it carries ([`ViewArrival`]): the deck's view, which
//! the placement policy follows ([`PlacementPolicy::follow_deck_window`]); a view an app asked for;
//! an app's window Android or iPadOS restored, reopened or closed by
//! [`PlacementPolicy::restored_window`]; or another window of WaOS's own carrying nothing, as
//! iPadOS's New Window opens, which closes.
//!
//! Invariant: a window WaOS closes because it does not use it brings the deck's window forward
//! first, while the closing window is still in sight, so the user lands in WaOS rather than where
//! the system puts them (`close_behind_deck`).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use waft::{
    App, AppLifecycleState, CompositionLayer, Context, Entity, FrameCallback, SchedulerBinding,
    ViewFocusEvent, ViewId as WaftViewId, ViewRef, WidgetsBinding, WidgetsBindingObserver,
    WindowRef,
};
use waft_embedder::{
    RequestId as WaftRequestId, ScreenId as WaftScreenId, ViewError as WaftViewError,
    ViewFocusState,
};
use waft_services::{SystemMouseCursor, SystemMouseCursors};
use waos_cap_clocks::HostClock;
use waos_cap_gpu::Gpu;
use waos_cap_lifecycle::{LifecycleRegistry, Presence};
use waos_cap_views::{
    Insets, RequestId, View, ViewConfig, ViewError, ViewEvent, ViewId, ViewMetrics, Window,
};

use crate::host::{
    CompositionSurfaceTarget, EmulationPatch, FallbackFrameTicker, FrameAllocators, FrameScheduler,
    GuestViewCmd, InputClocks, InputRouter, PointerIdAllocator, TextInputCmd, ViewEmulation,
    ViewRecord, ViewRecordSpec, WaftDisplayHub, WaftView, WaftWindow, WindowCaches, WindowCmd,
    decode_icon_image, from_waft_metrics, from_waft_rect, snapshot_screens, to_waft_rect,
    to_waft_size, to_waft_window_config,
};

use crate::logic::deck::{DeckMode, DeckPage, TabEntry, tab_page_metrics_with_padding};
use crate::logic::placement::{
    DeckHost, LaunchContainer, PlacementPolicy, RestoredWindow, ViewArrival, WindowRestoration,
};
use crate::os::Desktop;
use crate::state::deck::DeckState;
use crate::state::launcher::LauncherState;
use crate::state::lifecycle::AppLifecycleCoordinator;
use crate::ui::LAUNCHER_VIEW_TAG;

/// Grace window given to a mobile app to exit cleanly after the user dismisses its last tab/card.
const MOBILE_CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewPlacement {
    Window(WaftViewId),
    Embedded,
}

/// Snapshot handed to `ui::guest::ProgramCanvas` for one live guest view.
#[derive(Clone)]
pub struct GuestViewHandle {
    pub view_id: ViewId,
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
    record: Arc<ViewRecord>,
    placement: ViewPlacement,
    cursor: SystemMouseCursor,
    handles_back: bool,
    native_in_sight: Option<bool>,
    text_input_tx: mpsc::UnboundedSender<TextInputCmd>,
    text_input_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<TextInputCmd>>>>,
    window_caches: WindowCaches,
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
    fallback_tx: mpsc::UnboundedSender<(Option<WaftViewId>, FrameScheduler)>,
    policy: PlacementPolicy,
    deck: Option<Entity<DeckState>>,
    deck_host_focused: bool,
    deck_host_in_sight: bool,
    launcher: Option<Entity<LauncherState>>,
    pending: HashMap<WaftRequestId, PendingGuestView>,
    waft_to_logical: HashMap<WaftViewId, ViewId>,
    active: HashMap<ViewId, ActiveGuestView>,
    /// App windows restored by the OS (Android Recents task, iPadOS scene) waiting for their
    /// relaunched app's first `request_view` call.
    restored_views: HashMap<String, ViewRef>,
    /// Desktop OS integration owner (Windows/Linux default launcher only).
    desktop: Option<Desktop>,
    /// Queued Wayland `XDG_ACTIVATION_TOKEN` per app ID, consumed on window open or focus.
    activation_tokens: HashMap<String, String>,
    /// Emulation overrides applied automatically to every newly opened guest view (`--automate`).
    default_emulation: ViewEmulation,
    /// OS activity assertion preventing background throttling (macOS App Nap) while any view has
    /// `in_sight_override == Some(true)`.
    automation_activity: Option<crate::os::ActivityGuard>,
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
    pub desktop: Option<Desktop>,
    pub default_emulation: ViewEmulation,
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
            desktop,
            default_emulation,
        } = config;
        let (fallback_tx, mut fallback_rx) =
            mpsc::unbounded_channel::<(Option<WaftViewId>, FrameScheduler)>();
        let entity = app.new_entity(|cx| {
            if let Some(deck_entity) = &deck {
                cx.observe(deck_entity, |views: &mut Self, _deck, cx| {
                    views.sync_embedded_focus(cx);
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
                fallback_tx,
                policy,
                deck,
                deck_host_focused: true,
                deck_host_in_sight: true,
                launcher: None,
                pending: HashMap::new(),
                waft_to_logical: HashMap::new(),
                active: HashMap::new(),
                restored_views: HashMap::new(),
                desktop,
                activation_tokens: HashMap::new(),
                default_emulation,
                automation_activity: None,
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

        // Fallback frame pacing for headless/test platforms where `Platform::vsync_waiter()` is
        // `None`. Real desktop/mobile platforms pace directly via `VsyncWaiter::next_vsync`.
        app.spawn(async move |cx| {
            while let Some((target_view, scheduler)) = fallback_rx.recv().await {
                cx.update(|app| {
                    SchedulerBinding::schedule_frame_callback(
                        app,
                        FrameCallback::new(move |_app, _ts| {
                            scheduler.fire_fallback_tick();
                        }),
                        target_view,
                        false,
                        true,
                    );
                });
            }
        });

        entity
    }

    /// Applies a partial [`EmulationPatch`] to `id`, updates lifecycle/App-Nap state, and notifies
    /// UI subscribers so any automation overlay mounts or clears immediately.
    pub fn apply_emulation(
        &mut self,
        id: ViewId,
        patch: EmulationPatch,
        cx: &mut Context<Self>,
    ) -> Option<ViewEmulation> {
        let host_suspended = self.lifecycle.is_host_suspended();
        let next = self
            .active
            .get(&id)?
            .record
            .apply_emulation(patch, host_suspended);
        self.refresh_all_lifecycles(cx);
        cx.notify();
        Some(next)
    }

    /// Returns the logical view ID and active [`ViewEmulation`] for a native Waft window.
    pub fn emulation_for_waft_view(
        &self,
        waft_view_id: WaftViewId,
    ) -> Option<(ViewId, ViewEmulation)> {
        let logical = *self.waft_to_logical.get(&waft_view_id)?;
        let tracked = self.active.get(&logical)?;
        Some((logical, tracked.record.emulation()))
    }

    /// Returns the active [`ViewEmulation`] for a logical guest view (e.g. Deck tab).
    pub fn emulation_for_logical_view(&self, id: ViewId) -> Option<ViewEmulation> {
        self.active.get(&id).map(|t| t.record.emulation())
    }

    /// Attaches [`LauncherState`] so native window/task requests carry app titles & icons and
    /// app windows the OS restored (Android Recents, iPadOS scenes) relaunch their apps.
    pub fn attach_launcher(&mut self, launcher: Entity<LauncherState>, cx: &mut Context<Self>) {
        self.launcher = Some(launcher);
        let existing: Vec<ViewRef> = cx.platform().views();
        for view in existing {
            if view.request_id().is_none()
                && !self.waft_to_logical.contains_key(&view.id())
                && let Some(restored) = view
                    .initial_data()
                    .as_deref()
                    .and_then(WindowRestoration::parse)
            {
                self.open_restored_window(&view, restored, cx);
            }
        }
    }

    /// Shows the deck in `view` and makes the placement policy follow whether `view` is in a window
    /// WaOS manages: `None` on an iPhone, so apps open in tabs; `Some` on an iPad, Android and a
    /// desktop, so apps open in windows of their own.
    pub fn bind_deck_host(&mut self, view: &ViewRef, cx: &mut Context<Self>) {
        let Some(deck) = self.deck.clone() else {
            return;
        };
        let page_metrics = deck_metrics_from_waft(view);
        deck.update(cx, |d, _| d.set_host_view(view.id(), page_metrics));
        self.policy.follow_deck_window(view.window().is_some());
        self.push_embedded_metrics(page_metrics);
        self.refresh_all_lifecycles(cx);
    }

    /// Returns the app ID owning native Waft window `waft_view_id` if active.
    pub fn app_id_for_waft_view(&self, waft_view_id: WaftViewId) -> Option<&str> {
        let id = self.waft_to_logical.get(&waft_view_id)?;
        self.active.get(id).map(|v| v.record.app_id.as_str())
    }

    /// Returns whether `app_id` currently owns at least one standalone native OS window / Android
    /// Task (as opposed to an embedded Deck tab).
    pub fn has_native_window_for(&self, app_id: &str) -> bool {
        self.active
            .values()
            .any(|v| matches!(v.placement, ViewPlacement::Window(_)) && v.record.app_id == app_id)
    }

    /// Returns the canvas handle for logical `view_id` (used by embedded Deck tabs).
    pub fn canvas(&self, view_id: ViewId) -> Option<GuestViewHandle> {
        let v = self.active.get(&view_id)?;
        Some(self.make_handle(v))
    }

    /// Returns the canvas handle for native Waft window `waft_view_id`.
    pub fn canvas_for_waft_view(&self, waft_view_id: WaftViewId) -> Option<GuestViewHandle> {
        let id = self.waft_to_logical.get(&waft_view_id)?;
        self.canvas(*id)
    }

    fn make_handle(&self, v: &ActiveGuestView) -> GuestViewHandle {
        GuestViewHandle {
            view_id: v.record.id,
            layer: v.record.layer.clone(),
            cursor: v.cursor,
            input: v.record.input.clone(),
            metrics: v.record.metrics.clone(),
            text_input_rx: v.text_input_rx.clone(),
        }
    }

    fn pointer_allocator_for(&mut self, app_id: &str) -> Arc<PointerIdAllocator> {
        self.pointer_allocators
            .entry(app_id.to_owned())
            .or_insert_with(|| Arc::new(PointerIdAllocator::new()))
            .clone()
    }

    pub fn is_guest_view(&self, waft_view_id: WaftViewId) -> bool {
        self.waft_to_logical.contains_key(&waft_view_id)
    }

    /// Closes an embedded Deck tab view initiated by the user in the Deck UI.
    pub fn close_tab(&mut self, view_id: ViewId, cx: &mut Context<Self>) {
        self.close_embedded_view(view_id, cx);
    }

    /// Called by `GuestCanvasReader` whenever `WindowScope::maybe_of` observes a change in the
    /// native window's minimized or occluded state (e.g., macOS Space switch or occlusion).
    pub fn on_native_window_visibility_changed(
        &mut self,
        waft_view_id: WaftViewId,
        in_sight: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(&id) = self.waft_to_logical.get(&waft_view_id) else {
            return;
        };
        let Some(tracked) = self.active.get_mut(&id) else {
            return;
        };
        if tracked.native_in_sight == Some(in_sight) {
            return;
        }
        tracked.native_in_sight = Some(in_sight);
        let screen_id = cx
            .platform()
            .view(waft_view_id)
            .and_then(|v| v.metrics().screen);
        tracked
            .record
            .set_visibility(in_sight, self.lifecycle.is_host_suspended(), screen_id);
        self.refresh_all_lifecycles(cx);
    }

    /// Called by `DeckReader` whenever `WindowScope::maybe_of` observes the Deck host window
    /// becoming occluded/minimized or visible again.
    pub fn on_deck_host_visibility_changed(&mut self, in_sight: bool, cx: &mut Context<Self>) {
        if self.deck_host_in_sight == in_sight {
            return;
        }
        self.deck_host_in_sight = in_sight;
        self.refresh_all_lifecycles(cx);
    }

    fn make_fallback_ticker(&self, target_view: Option<WaftViewId>) -> FallbackFrameTicker {
        let tx = self.fallback_tx.clone();
        Arc::new(move |scheduler| {
            let _ = tx.send((target_view, scheduler));
        })
    }

    fn resolve_screen_id(
        &self,
        waft_view: Option<&ViewRef>,
        cx: &Context<Self>,
    ) -> Option<WaftScreenId> {
        waft_view.and_then(|v| v.metrics().screen).or_else(|| {
            cx.platform()
                .screens()
                .and_then(|s| s.screens().into_iter().next().map(|sc| sc.id))
        })
    }

    fn handle_cmd(&mut self, cmd: GuestViewCmd, cx: &mut Context<Self>) {
        match cmd {
            GuestViewCmd::RequestView {
                app_id,
                request_id,
                config,
            } => self.request_view(app_id, request_id, config, cx),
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

    fn handle_window_cmd(&mut self, id: ViewId, cmd: WindowCmd, cx: &mut Context<Self>) {
        let Some(ViewPlacement::Window(waft_id)) = self.active.get(&id).map(|v| v.placement) else {
            return;
        };
        let Some(w) = cx.platform().view(waft_id).and_then(|v| v.window()) else {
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
                crate::os::activate_application();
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
        let surface = FrameAllocators::of(&platform).map(|allocators| {
            Arc::new(CompositionSurfaceTarget::new(
                self.gpu.clone(),
                layer.clone(),
                allocators,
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

        let waft_cfg = self.window_config(&app_id, config.window, cx);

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

    fn window_config(
        &mut self,
        app_id: &str,
        window: Option<waos_cap_views::WindowConfig>,
        cx: &Context<Self>,
    ) -> waft_embedder::WindowConfig {
        let mut waft_cfg = to_waft_window_config(window);
        let app = self
            .launcher
            .as_ref()
            .and_then(|l| l.read(cx).app_status(app_id));
        if waft_cfg.title.is_empty()
            && let Some(app) = &app
        {
            waft_cfg.title = app.entry.name.clone();
        }
        if waft_cfg.icon.is_none()
            && let Some(bytes) = app.as_ref().and_then(|a| a.icon_bytes.as_deref())
        {
            waft_cfg.icon = decode_icon_image(bytes);
        }
        let token = self.activation_tokens.remove(app_id);
        if let Some(desktop) = &self.desktop {
            desktop.configure_window(&mut waft_cfg, app_id, app.as_ref(), token);
        }
        waft_cfg
    }

    fn resolve_app_icon(
        &self,
        app_id: &str,
        cx: &Context<Self>,
    ) -> Option<waft_embedder::IconImage> {
        let bytes = self.launcher.as_ref()?.read(cx).icon_for(app_id)?;
        decode_icon_image(&bytes)
    }

    /// Reopens or closes `waft_view`, an app's window the OS restored, as the placement policy
    /// says; waits for [`Self::attach_launcher`] where no launcher is attached yet.
    fn open_restored_window(
        &mut self,
        waft_view: &ViewRef,
        restored: WindowRestoration,
        cx: &mut Context<Self>,
    ) {
        let Some(launcher) = self.launcher.clone() else {
            return;
        };
        let app_runs = self.has_views_or_requests_for(&restored.app_id);
        let outcome = self.policy.restored_window(&restored, app_runs);
        let app_id = restored.app_id;
        match outcome {
            RestoredWindow::Reopen => {
                self.restored_views
                    .insert(app_id.clone(), Rc::clone(waft_view));
            }
            RestoredWindow::CloseAndOpen | RestoredWindow::Close => {
                self.close_unused_window(waft_view, cx);
            }
        }
        if outcome != RestoredWindow::Close {
            launcher.update(cx, |s, cx| s.launch_or_focus(app_id, cx));
        }
    }

    /// Closes the window of `view`, which WaOS does not use, behind the deck's window.
    fn close_unused_window(&self, view: &ViewRef, cx: &Context<Self>) {
        tracing::info!(view = view.id().0, "closing a window WaOS does not use");
        close_behind_deck(self.deck_window(cx), view);
    }

    /// The window the deck is shown in, where it has one WaOS manages.
    fn deck_window(&self, cx: &Context<Self>) -> Option<WindowRef> {
        let host = self.deck.as_ref()?.read(cx).host_view_id()?;
        cx.platform().view(host)?.window()
    }

    fn deck_host(&self, cx: &Context<Self>) -> DeckHost {
        match &self.deck {
            None => DeckHost::Absent,
            Some(deck) if deck.read(cx).host_view_id().is_some() => DeckHost::Bound,
            Some(_) => DeckHost::Unbound,
        }
    }

    fn is_deck_host(&self, waft_id: WaftViewId, cx: &Context<Self>) -> bool {
        self.deck
            .as_ref()
            .is_some_and(|deck| deck.read(cx).host_view_id() == Some(waft_id))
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
        let id = self.hub.registry().mint_id();
        let initial_metrics = deck.read(cx).page_metrics();
        let metrics = Arc::new(Mutex::new(initial_metrics));
        let host_waft_id = deck.read(cx).host_view_id();
        let host_view = host_waft_id.and_then(|hid| cx.platform().view(hid));
        let screen_id = self.resolve_screen_id(host_view.as_ref(), cx);
        let fallback = self.make_fallback_ticker(host_waft_id);
        let pointer_ids = self.pointer_allocator_for(&app_id);

        let (record, events_rx) = ViewRecord::new(ViewRecordSpec {
            id,
            app_id: app_id.clone(),
            title: title.clone(),
            focused: self.deck_host_focused,
            in_sight: self.deck_host_in_sight,
            layer,
            surface: surface.clone(),
            metrics: metrics.clone(),
            clock: self.clock.clone(),
            input_clocks: self.input_clocks.clone(),
            pointer_ids,
            vsync_waiter: cx.platform().vsync_waiter(),
            fallback_ticker: Some(fallback),
            initial_screen: screen_id,
        });
        if self.default_emulation != ViewEmulation::default() {
            record.apply_emulation(
                EmulationPatch::from_state(self.default_emulation),
                self.lifecycle.is_host_suspended(),
            );
        }
        self.hub.registry().register(record.clone());

        let (text_input_tx, text_input_rx) = mpsc::unbounded_channel();
        self.active.insert(
            id,
            ActiveGuestView {
                record: record.clone(),
                placement: ViewPlacement::Embedded,
                cursor: SystemMouseCursors::BASIC,
                handles_back: false,
                native_in_sight: None,
                text_input_tx,
                text_input_rx: Arc::new(Mutex::new(Some(text_input_rx))),
                window_caches: WindowCaches::new(Default::default(), false, false),
            },
        );

        let view: Arc<dyn View> = Arc::new(WaftView::new(
            id,
            request_id,
            initial_data,
            metrics,
            surface,
            None,
            events_rx,
            record.events_taken.clone(),
            record.frame_scheduler.clone(),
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
        if self.is_deck_host(waft_view.id(), cx) {
            return;
        }
        let arrival = ViewArrival::classify(
            waft_view.initial_data().as_deref(),
            waft_view.request_id().is_some(),
            self.deck_host(cx),
        );
        match arrival {
            ViewArrival::Deck => self.bind_deck_host(waft_view, cx),
            ViewArrival::Requested => self.bind_requested_view(waft_view, cx),
            ViewArrival::UnusedWaosWindow => self.close_unused_window(waft_view, cx),
            ViewArrival::RestoredApp(restored) => {
                self.open_restored_window(waft_view, restored, cx);
            }
            ViewArrival::Other => {}
        }
    }

    /// Binds `waft_view` to the app request it answers; a view requested by WaOS itself (the
    /// launcher's, a prompt's) is not a guest view.
    fn bind_requested_view(&mut self, waft_view: &ViewRef, cx: &mut Context<Self>) {
        if let Some(pending) = waft_view
            .request_id()
            .and_then(|req| self.pending.remove(&req))
        {
            self.bind_native_view(waft_view, pending, cx);
        }
    }

    fn bind_native_view(
        &mut self,
        waft_view: &ViewRef,
        pending: PendingGuestView,
        cx: &mut Context<Self>,
    ) {
        let waft_id = waft_view.id();
        let id = self.hub.registry().mint_id();
        let metrics = Arc::new(Mutex::new(guest_window_metrics_from_waft(waft_view)));
        let window_caches = snapshot_window_caches(waft_view);
        let initial_in_sight = pending.visible
            && waft_view
                .window()
                .is_none_or(|w| !w.is_minimized() && !w.is_occluded());
        let initial_focused = initial_in_sight;
        let screen_id = self.resolve_screen_id(Some(waft_view), cx);
        let fallback = self.make_fallback_ticker(Some(waft_id));
        let pointer_ids = self.pointer_allocator_for(&pending.app_id);

        let (record, events_rx) = ViewRecord::new(ViewRecordSpec {
            id,
            app_id: pending.app_id.clone(),
            title: pending.title,
            focused: initial_focused,
            in_sight: initial_in_sight,
            layer: pending.layer,
            surface: pending.surface.clone(),
            metrics: metrics.clone(),
            clock: self.clock.clone(),
            input_clocks: self.input_clocks.clone(),
            pointer_ids,
            vsync_waiter: cx.platform().vsync_waiter(),
            fallback_ticker: Some(fallback),
            initial_screen: screen_id,
        });
        if self.default_emulation != ViewEmulation::default() {
            record.apply_emulation(
                EmulationPatch::from_state(self.default_emulation),
                self.lifecycle.is_host_suspended(),
            );
        }
        self.hub.registry().register(record.clone());

        let (text_input_tx, text_input_rx) = mpsc::unbounded_channel();
        let window: Option<Arc<dyn Window>> = waft_view.window().map(|_| {
            Arc::new(WaftWindow::new(
                id,
                self.hub.registry().clone(),
                window_caches.clone(),
                self.view_tx.clone(),
            )) as Arc<dyn Window>
        });

        self.waft_to_logical.insert(waft_id, id);
        self.active.insert(
            id,
            ActiveGuestView {
                record: record.clone(),
                placement: ViewPlacement::Window(waft_id),
                cursor: SystemMouseCursors::BASIC,
                handles_back: false,
                native_in_sight: Some(initial_in_sight),
                text_input_tx,
                text_input_rx: Arc::new(Mutex::new(Some(text_input_rx))),
                window_caches,
            },
        );

        let view: Arc<dyn View> = Arc::new(WaftView::new(
            id,
            pending.request_id,
            pending.initial_data,
            metrics,
            pending.surface,
            window,
            events_rx,
            record.events_taken.clone(),
            record.frame_scheduler.clone(),
            self.view_tx.clone(),
        ));
        self.hub.state_for(&pending.app_id).add_view(view);
        if pending.visible {
            crate::os::activate_application();
        }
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

    fn on_view_removed(&mut self, waft_id: WaftViewId, cx: &mut Context<Self>) {
        self.restored_views.retain(|_, view| view.id() != waft_id);
        let Some(id) = self.waft_to_logical.remove(&waft_id) else {
            return;
        };
        if let Some(removed) = self.active.remove(&id) {
            let app_id = removed.record.app_id.clone();
            self.lifecycle.pulse_request_lease(&app_id);
            self.hub.registry().remove(id);
            self.hub.state_for(&app_id).remove_view(id);
            if !self.has_views_for(&app_id) {
                self.pointer_allocators.remove(&app_id);
                self.policy.release_app(&app_id);
                self.lifecycle.notify_views_cleared(&app_id);
                if cfg!(any(target_os = "android", target_os = "ios"))
                    && let Some(launcher) = &self.launcher
                {
                    launcher
                        .read(cx)
                        .stop_if_unresponsive(&app_id, MOBILE_CLOSE_GRACE);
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

        for tracked in self.active.values_mut() {
            let ViewPlacement::Window(waft_id) = tracked.placement else {
                continue;
            };
            let Some(waft_view) = platform.view(waft_id) else {
                continue;
            };
            let next_metrics = guest_window_metrics_from_waft(&waft_view);
            let metrics_changed = {
                let mut guard = tracked
                    .record
                    .metrics
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let changed = *guard != next_metrics;
                *guard = next_metrics;
                changed
            };
            if metrics_changed {
                let _ = tracked
                    .record
                    .events_tx
                    .send(ViewEvent::Metrics(next_metrics));
            }
            if refresh_window_caches(&waft_view, &tracked.window_caches) {
                let _ = tracked.record.events_tx.send(ViewEvent::WindowChanged);
            }
        }
        self.refresh_all_lifecycles(cx);
    }

    fn push_embedded_metrics(&self, next_metrics: ViewMetrics) {
        for tracked in self.active.values() {
            if tracked.placement != ViewPlacement::Embedded {
                continue;
            }
            let changed = {
                let mut guard = tracked
                    .record
                    .metrics
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let changed = *guard != next_metrics;
                *guard = next_metrics;
                changed
            };
            if changed {
                let _ = tracked
                    .record
                    .events_tx
                    .send(ViewEvent::Metrics(next_metrics));
            }
        }
    }

    fn on_view_close_requested(&self, waft_id: WaftViewId) -> bool {
        let Some(&id) = self.waft_to_logical.get(&waft_id) else {
            return false;
        };
        let Some(tracked) = self.active.get(&id) else {
            return false;
        };
        self.lifecycle.pulse_request_lease(&tracked.record.app_id);
        let _ = tracked.record.events_tx.send(ViewEvent::CloseRequested);
        true
    }

    fn on_view_focus_changed(&mut self, event: ViewFocusEvent, cx: &mut Context<Self>) {
        let focused = event.state == ViewFocusState::Focused;
        if let Some(deck) = &self.deck
            && deck.read(cx).host_view_id() == Some(event.view_id)
        {
            self.deck_host_focused = focused;
            self.sync_embedded_focus(cx);
        }
        if let Some(&id) = self.waft_to_logical.get(&event.view_id) {
            self.hub.registry().set_focus(id, focused);
        }
        self.refresh_all_lifecycles(cx);
    }

    fn sync_embedded_focus(&self, cx: &Context<Self>) {
        let Some(deck) = &self.deck else {
            return;
        };
        let model = deck.read(cx).model();
        let active_tab = match (model.mode, model.active) {
            (DeckMode::Page, DeckPage::Tab(tab_id)) if self.deck_host_focused => Some(tab_id),
            _ => None,
        };
        if let Some(tab_id) = active_tab {
            self.hub.registry().set_focus(tab_id, true);
        } else {
            for (&id, tracked) in &self.active {
                if tracked.placement == ViewPlacement::Embedded {
                    self.hub.registry().set_focus(id, false);
                }
            }
        }
    }

    fn on_app_lifecycle_changed(&mut self, state: AppLifecycleState, cx: &mut Context<Self>) {
        if self.lifecycle.on_host_lifecycle_changed(state) {
            self.refresh_all_lifecycles(cx);
        }
    }

    fn refresh_all_lifecycles(&mut self, cx: &mut Context<Self>) {
        let mut by_app: HashMap<String, Vec<Presence>> = HashMap::new();
        let host_suspended = self.lifecycle.is_host_suspended();
        let platform = cx.platform();
        let deck_host_screen = self
            .deck
            .as_ref()
            .and_then(|d| d.read(cx).host_view_id())
            .and_then(|hid| platform.view(hid))
            .and_then(|v| v.metrics().screen);
        let active_embedded_tab = self.deck.as_ref().and_then(|deck| {
            let model = deck.read(cx).model();
            (model.mode == DeckMode::Page)
                .then_some(model.active)
                .and_then(|page| match page {
                    DeckPage::Tab(tab_id) => Some(tab_id),
                    DeckPage::Home => None,
                })
        });
        let deck_host_in_sight = self.deck_host_in_sight;
        let deck_host_focused = self.deck_host_focused;

        for (&id, tracked) in &mut self.active {
            let (presence, screen_id) = match tracked.placement {
                ViewPlacement::Embedded => {
                    let on_screen = deck_host_in_sight && active_embedded_tab == Some(id);
                    (
                        Presence {
                            on_screen,
                            occluded: !deck_host_in_sight,
                            focused: on_screen && deck_host_focused,
                        },
                        deck_host_screen,
                    )
                }
                ViewPlacement::Window(waft_id) => {
                    let view = platform.view(waft_id);
                    let (minimized, occluded) = view
                        .as_ref()
                        .and_then(|v| v.window())
                        .map(|w| (w.is_minimized(), w.is_occluded()))
                        .unwrap_or((false, false));
                    let presence = Presence {
                        on_screen: !minimized,
                        occluded,
                        focused: tracked.record.is_focused(),
                    };
                    tracked.native_in_sight = Some(presence.in_sight());
                    (presence, view.and_then(|v| v.metrics().screen))
                }
            };
            tracked
                .record
                .set_visibility(presence.in_sight(), host_suspended, screen_id);
            let effective_in_sight = tracked.record.frame_scheduler.is_in_sight();
            let effective_focused = tracked.record.is_focused();
            by_app
                .entry(tracked.record.app_id.clone())
                .or_default()
                .push(Presence {
                    on_screen: effective_in_sight,
                    occluded: !effective_in_sight,
                    focused: effective_focused,
                });
        }

        let needs_activity = self
            .active
            .values()
            .any(|t| t.record.frame_scheduler.in_sight_override() == Some(true));
        if needs_activity && self.automation_activity.is_none() {
            self.automation_activity =
                crate::os::begin_user_activity("WaOS view visibility emulation");
        } else if !needs_activity {
            self.automation_activity = None;
        }

        self.lifecycle.sync_app_presences(by_app);
    }

    fn set_cursor(&mut self, id: ViewId, cursor: SystemMouseCursor, cx: &mut Context<Self>) {
        if let Some(tracked) = self.active.get_mut(&id)
            && tracked.cursor != cursor
        {
            tracked.cursor = cursor;
            cx.notify();
        }
    }

    fn set_handles_back(&mut self, id: ViewId, handles: bool) {
        if let Some(tracked) = self.active.get_mut(&id) {
            tracked.handles_back = handles;
        }
    }

    fn on_pop_route(&mut self, waft_id: WaftViewId, cx: &mut Context<Self>) -> bool {
        if let Some(&id) = self.waft_to_logical.get(&waft_id)
            && let Some(tracked) = self.active.get(&id)
        {
            self.lifecycle.pulse_request_lease(&tracked.record.app_id);
            let event = if tracked.handles_back {
                ViewEvent::PopRoute
            } else {
                ViewEvent::CloseRequested
            };
            let _ = tracked.record.events_tx.send(event);
            return true;
        }

        if let Some(deck) = self.deck.clone()
            && deck.read(cx).host_view_id() == Some(waft_id)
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
                    self.lifecycle.pulse_request_lease(&tab.record.app_id);
                    let _ = tab.record.events_tx.send(ViewEvent::PopRoute);
                    return true;
                }
                deck.update(cx, |d, cx| d.select_page(DeckPage::Home, cx));
                return true;
            }
        }

        false
    }

    /// Stores a Wayland `XDG_ACTIVATION_TOKEN` for `app_id` to consume when its window opens or
    /// comes forward.
    pub fn set_activation_token(&mut self, app_id: String, token: String) {
        self.activation_tokens.insert(app_id, token);
    }

    /// Brings the desktop Launcher window forward, honoring `activation_token` on Linux Wayland.
    pub fn focus_launcher(&self, activation_token: Option<&str>, cx: &Context<Self>) {
        let platform = cx.platform();
        if let Some(window) = platform
            .views()
            .into_iter()
            .find(|v| v.initial_data().as_deref() == Some(LAUNCHER_VIEW_TAG))
            .and_then(|v| v.window())
        {
            window.show();
            Desktop::activate_window(&platform, &window, activation_token);
        }
    }

    fn focus_view(&mut self, id: ViewId, cx: &mut Context<Self>) {
        let Some((placement, app_id)) = self
            .active
            .get(&id)
            .map(|v| (v.placement, v.record.app_id.clone()))
        else {
            return;
        };
        let token = self.activation_tokens.remove(&app_id);
        let platform = cx.platform();
        match placement {
            ViewPlacement::Window(waft_id) => {
                if let Some(w) = platform.view(waft_id).and_then(|v| v.window()) {
                    w.show();
                    Desktop::activate_window(&platform, &w, token.as_deref());
                } else {
                    crate::os::activate_application();
                }
                self.refresh_all_lifecycles(cx);
            }
            ViewPlacement::Embedded => {
                if let Some(deck) = self.deck.clone() {
                    let host_id = deck.read(cx).host_view_id();
                    deck.update(cx, |d, cx| d.focus_tab(id, cx));
                    if let Some(w) = host_id.and_then(|hid| platform.view(hid)?.window()) {
                        w.show();
                        Desktop::activate_window(&platform, &w, token.as_deref());
                    } else {
                        crate::os::activate_application();
                    }
                }
            }
        }
    }

    fn close_view(&mut self, id: ViewId, cx: &mut Context<Self>) {
        let Some(placement) = self.active.get(&id).map(|v| v.placement) else {
            return;
        };
        match placement {
            ViewPlacement::Window(waft_id) => {
                if let Some(w) = cx.platform().view(waft_id).and_then(|v| v.window()) {
                    w.close();
                }
            }
            ViewPlacement::Embedded => self.close_embedded_view(id, cx),
        }
    }

    fn close_embedded_view(&mut self, id: ViewId, cx: &mut Context<Self>) {
        let Some(removed) = self.active.remove(&id) else {
            return;
        };
        let app_id = removed.record.app_id.clone();
        self.lifecycle.pulse_request_lease(&app_id);
        let _ = removed.record.events_tx.send(ViewEvent::CloseRequested);
        self.hub.registry().remove(id);
        self.hub.state_for(&app_id).remove_view(id);
        if let Some(deck) = self.deck.clone() {
            deck.update(cx, |d, cx| d.remove_tab(id, cx));
        }
        if !self.has_views_for(&app_id) {
            self.pointer_allocators.remove(&app_id);
            self.policy.release_app(&app_id);
            self.lifecycle.notify_views_cleared(&app_id);
            if let Some(launcher) = &self.launcher {
                launcher
                    .read(cx)
                    .stop_if_unresponsive(&app_id, MOBILE_CLOSE_GRACE);
            }
        }
        self.refresh_all_lifecycles(cx);
        cx.notify();
    }

    fn close_app_windows(&mut self, app_id: &str, cx: &mut Context<Self>) {
        let targets: Vec<(ViewId, ViewPlacement)> = self
            .active
            .iter()
            .filter_map(|(&id, tracked)| {
                (tracked.record.app_id == app_id).then_some((id, tracked.placement))
            })
            .collect();
        for (id, placement) in targets {
            match placement {
                ViewPlacement::Window(waft_id) => {
                    if let Some(w) = cx.platform().view(waft_id).and_then(|v| v.window()) {
                        w.close();
                    }
                }
                ViewPlacement::Embedded => self.close_embedded_view(id, cx),
            }
        }
    }

    fn has_views_for(&self, app_id: &str) -> bool {
        self.active.values().any(|v| v.record.app_id == app_id)
    }

    fn has_views_or_requests_for(&self, app_id: &str) -> bool {
        self.has_views_for(app_id)
            || self.pending.values().any(|p| p.app_id == app_id)
            || self.restored_views.contains_key(app_id)
    }
}

/// Activates `deck_window`, then closes `unused`'s window: activated first, while the closing
/// window is still in sight, as Android requires of an app that brings its own task forward.
fn close_behind_deck(deck_window: Option<WindowRef>, unused: &ViewRef) {
    if let Some(deck) = deck_window {
        deck.activate();
    }
    if let Some(window) = unused.window() {
        window.close();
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

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use waft::{ViewId as WaftViewId, ViewRef, WindowConfig, WindowRef};
    use waft_test::{TestView, TestWindow};

    use super::close_behind_deck;

    fn window_with_view(id: u64) -> Rc<TestWindow> {
        TestWindow::around(
            TestView::new(800.0, 600.0).with_id(WaftViewId(id)),
            WindowConfig::default(),
        )
    }

    #[test]
    fn an_unused_window_closes_after_the_deck_window_comes_forward() {
        let deck = window_with_view(1);
        let unused = window_with_view(2);
        let unused_view: ViewRef = unused.test_view().clone();

        close_behind_deck(Some(deck.clone() as WindowRef), &unused_view);

        assert_eq!(deck.activations(), 1, "the deck's window came forward");
        assert_eq!(deck.closes(), 0);
        assert_eq!(unused.closes(), 1, "the unused window closed");
    }

    #[test]
    fn an_unused_window_closes_where_the_deck_has_no_window() {
        let unused = window_with_view(2);
        let unused_view: ViewRef = unused.test_view().clone();

        close_behind_deck(None, &unused_view);

        assert_eq!(unused.closes(), 1);
    }
}
