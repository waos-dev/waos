//! `waos_cap_views::{View, Window}` implementations keyed by logical WaOS [`ViewId`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use waos_cap_gpu::surface_target_object;
use waos_cap_views::{
    Rect, RequestId, ScreenId, Size, TextInput, View, ViewEventReceiver, ViewId, ViewMetrics,
    Window,
};
use waos_kernel::Object;

use super::convert::parse_cursor;
use super::display::{GuestViewCmd, WindowCmd};
use super::registry::{FrameScheduler, ViewRegistry};
use super::surface::CompositionSurfaceTarget;
use super::text_input::WaftTextInput;

/// Shared window-state caches updated by the main thread on metrics/window changes.
#[derive(Clone)]
pub struct WindowCaches {
    pub frame: Arc<Mutex<Rect>>,
    pub maximized: Arc<AtomicBool>,
    pub fullscreen: Arc<AtomicBool>,
}

impl WindowCaches {
    pub fn new(frame: Rect, maximized: bool, fullscreen: bool) -> Self {
        Self {
            frame: Arc::new(Mutex::new(frame)),
            maximized: Arc::new(AtomicBool::new(maximized)),
            fullscreen: Arc::new(AtomicBool::new(fullscreen)),
        }
    }

    pub fn update(&self, frame: Rect, maximized: bool, fullscreen: bool) {
        *self.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
        self.maximized.store(maximized, Ordering::Release);
        self.fullscreen.store(fullscreen, Ordering::Release);
    }
}

pub struct WaftView {
    id: ViewId,
    request_id: RequestId,
    initial_data: Option<String>,
    metrics: Arc<Mutex<ViewMetrics>>,
    surface: Option<Arc<CompositionSurfaceTarget>>,
    window: Option<Arc<dyn Window>>,
    events: Mutex<Option<ViewEventReceiver>>,
    events_taken: Arc<AtomicBool>,
    frame_scheduler: FrameScheduler,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
}

impl WaftView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: ViewId,
        request_id: RequestId,
        initial_data: Option<String>,
        metrics: Arc<Mutex<ViewMetrics>>,
        surface: Option<Arc<CompositionSurfaceTarget>>,
        window: Option<Arc<dyn Window>>,
        events: ViewEventReceiver,
        events_taken: Arc<AtomicBool>,
        frame_scheduler: FrameScheduler,
        view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    ) -> Self {
        Self {
            id,
            request_id,
            initial_data,
            metrics,
            surface,
            window,
            events: Mutex::new(Some(events)),
            events_taken,
            frame_scheduler,
            view_tx,
        }
    }
}

impl View for WaftView {
    fn id(&self) -> ViewId {
        self.id
    }

    fn request_id(&self) -> RequestId {
        self.request_id
    }

    fn initial_data(&self) -> Option<String> {
        self.initial_data.clone()
    }

    fn metrics(&self) -> ViewMetrics {
        *self.metrics.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn window(&self) -> Option<Arc<dyn Window>> {
        self.window.clone()
    }

    fn surface_target(&self) -> Option<Object> {
        self.surface
            .as_ref()
            .map(|s| surface_target_object(s.clone()))
    }

    fn request_frame(&self) {
        // Direct idempotent level-triggered demand on the view's own `FrameScheduler` (no
        // unbounded UI command hop, no missed-edge deadlock, no frame pile-up).
        self.frame_scheduler.request_frame();
    }

    fn present(&self) {
        if let Some(surface) = &self.surface {
            surface.present(self.frame_scheduler.begin_frame());
        }
    }

    fn set_cursor(&self, cursor: &str) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::SetCursor(self.id, parse_cursor(cursor)));
    }

    fn set_handles_back(&self, handles: bool) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::SetHandlesBack(self.id, handles));
    }

    fn text_input(&self) -> Option<Arc<dyn TextInput>> {
        Some(Arc::new(WaftTextInput::new(self.id, self.view_tx.clone())))
    }

    fn take_events(&self) -> Option<ViewEventReceiver> {
        let rx = self.events.lock().unwrap_or_else(|p| p.into_inner()).take();
        if rx.is_some() {
            self.events_taken.store(true, Ordering::Release);
        }
        rx
    }
}

pub struct WaftWindow {
    id: ViewId,
    registry: Arc<ViewRegistry>,
    caches: WindowCaches,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
}

impl WaftWindow {
    pub fn new(
        id: ViewId,
        registry: Arc<ViewRegistry>,
        caches: WindowCaches,
        view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    ) -> Self {
        Self {
            id,
            registry,
            caches,
            view_tx,
        }
    }

    fn send(&self, cmd: WindowCmd) {
        let _ = self.view_tx.send(GuestViewCmd::Window(self.id, cmd));
    }
}

impl Window for WaftWindow {
    fn frame(&self) -> Rect {
        *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_frame(&self, frame: Rect) {
        *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
        self.send(WindowCmd::SetFrame(frame));
    }

    fn set_title(&self, title: &str) {
        let title = title.to_owned();
        self.registry.set_title(self.id, title.clone());
        self.send(WindowCmd::SetTitle(title));
    }

    fn set_min_size(&self, size: Option<Size>) {
        self.send(WindowCmd::SetMinSize(size));
    }

    fn set_max_size(&self, size: Option<Size>) {
        self.send(WindowCmd::SetMaxSize(size));
    }

    fn show(&self) {
        self.send(WindowCmd::Show);
    }

    fn hide(&self) {
        self.send(WindowCmd::Hide);
    }

    fn close(&self) {
        self.send(WindowCmd::Close);
    }

    fn drag(&self) {
        self.send(WindowCmd::Drag);
    }

    fn is_maximized(&self) -> bool {
        self.caches.maximized.load(Ordering::Acquire)
    }

    fn set_maximized(&self, maximized: bool) {
        self.send(WindowCmd::SetMaximized(maximized));
    }

    fn set_minimized(&self, minimized: bool) {
        self.send(WindowCmd::SetMinimized(minimized));
    }

    fn is_fullscreen(&self) -> bool {
        self.caches.fullscreen.load(Ordering::Acquire)
    }

    fn set_fullscreen(&self, fullscreen: bool, screen: Option<ScreenId>) {
        self.send(WindowCmd::SetFullscreen { fullscreen, screen });
    }

    fn activate(&self) {
        self.send(WindowCmd::Activate);
    }
}
