//! `waos_cap_views::{View, Window}` implementations backed by `MainBridge`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use waft_embedder::ViewId as WaftViewId;
use waos_bridge_waos_gpu::surface_target_object;
use waos_cap_views::{
    Rect, RequestId, ScreenId, Size, View, ViewEvent, ViewId, ViewMetrics, Window,
};
use waos_kernel::Object;

use super::commands::{MainBridge, MainCmd, WindowCmd};
use super::convert::parse_cursor;
use super::surface::CompositionSurfaceTarget;

/// Shared window-state caches updated by the main thread on every window/metrics change.
#[derive(Clone)]
pub(crate) struct WindowCaches {
    pub(crate) frame: Arc<Mutex<Rect>>,
    pub(crate) maximized: Arc<AtomicBool>,
    pub(crate) fullscreen: Arc<AtomicBool>,
}

impl WindowCaches {
    pub(crate) fn new(frame: Rect, maximized: bool, fullscreen: bool) -> Self {
        Self {
            frame: Arc::new(Mutex::new(frame)),
            maximized: Arc::new(AtomicBool::new(maximized)),
            fullscreen: Arc::new(AtomicBool::new(fullscreen)),
        }
    }

    pub(crate) fn update(&self, frame: Rect, maximized: bool, fullscreen: bool) {
        *self.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
        self.maximized.store(maximized, Ordering::Release);
        self.fullscreen.store(fullscreen, Ordering::Release);
    }
}

pub(crate) struct WaftView {
    id: ViewId,
    request_id: RequestId,
    initial_data: Option<String>,
    waft_id: WaftViewId,
    metrics: Arc<Mutex<ViewMetrics>>,
    surface: Option<Arc<CompositionSurfaceTarget>>,
    window: Option<Arc<dyn Window>>,
    events: Mutex<Option<mpsc::UnboundedReceiver<ViewEvent>>>,
    bridge: MainBridge,
}

impl WaftView {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        waft_id: WaftViewId,
        request_id: RequestId,
        initial_data: Option<String>,
        metrics: Arc<Mutex<ViewMetrics>>,
        surface: Option<Arc<CompositionSurfaceTarget>>,
        window: Option<Arc<dyn Window>>,
        events: mpsc::UnboundedReceiver<ViewEvent>,
        bridge: MainBridge,
    ) -> Self {
        Self {
            id: ViewId::new(waft_id.0),
            request_id,
            initial_data,
            waft_id,
            metrics,
            surface,
            window,
            events: Mutex::new(Some(events)),
            bridge,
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
        let _ = self.bridge.send(MainCmd::RequestFrame(self.waft_id));
    }

    fn present(&self) {
        if let Some(surface) = &self.surface {
            surface.present();
        }
    }

    fn set_cursor(&self, cursor: &str) {
        let _ = self
            .bridge
            .send(MainCmd::SetCursor(self.waft_id, parse_cursor(cursor)));
    }

    fn take_events(&self) -> Option<mpsc::UnboundedReceiver<ViewEvent>> {
        self.events.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

pub(crate) struct WaftWindow {
    waft_id: WaftViewId,
    bridge: MainBridge,
    caches: WindowCaches,
}

impl WaftWindow {
    pub(crate) fn new(waft_id: WaftViewId, bridge: MainBridge, caches: WindowCaches) -> Self {
        Self {
            waft_id,
            bridge,
            caches,
        }
    }
}

impl Window for WaftWindow {
    fn frame(&self) -> Rect {
        *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_frame(&self, frame: Rect) {
        *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetFrame(frame));
    }

    fn set_title(&self, title: &str) {
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetTitle(title.to_owned()));
    }

    fn set_min_size(&self, size: Option<Size>) {
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetMinSize(size));
    }

    fn set_max_size(&self, size: Option<Size>) {
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetMaxSize(size));
    }

    fn show(&self) {
        self.bridge.send_window(self.waft_id, WindowCmd::Show);
    }

    fn hide(&self) {
        self.bridge.send_window(self.waft_id, WindowCmd::Hide);
    }

    fn close(&self) {
        self.bridge.send_window(self.waft_id, WindowCmd::Close);
    }

    fn drag(&self) {
        self.bridge.send_window(self.waft_id, WindowCmd::Drag);
    }

    fn is_maximized(&self) -> bool {
        self.caches.maximized.load(Ordering::Acquire)
    }

    fn set_maximized(&self, maximized: bool) {
        self.caches.maximized.store(maximized, Ordering::Release);
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetMaximized(maximized));
    }

    fn set_minimized(&self, minimized: bool) {
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetMinimized(minimized));
    }

    fn is_fullscreen(&self) -> bool {
        self.caches.fullscreen.load(Ordering::Acquire)
    }

    fn set_fullscreen(&self, fullscreen: bool, screen: Option<ScreenId>) {
        self.caches.fullscreen.store(fullscreen, Ordering::Release);
        self.bridge
            .send_window(self.waft_id, WindowCmd::SetFullscreen(fullscreen, screen));
    }

    fn activate(&self) {
        self.bridge.send_window(self.waft_id, WindowCmd::Activate);
    }
}
