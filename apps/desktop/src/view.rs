//! `waos_cap_views::{View, Window}` implementations backed by `MainBridge`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use waft_embedder::ViewId as WaftViewId;
use waos_bridge_waos_gpu::surface_target_object;
use waos_cap_views::{Rect, ScreenId, Size, View, ViewEvent, ViewId, ViewMetrics, Window};
use waos_kernel::Object;

use crate::commands::{MainBridge, MainCmd, WindowCmd};
use crate::convert::parse_cursor;
use crate::surface::WaftSurfaceTarget;

/// Shared window-state caches updated by the main thread and read as fallback if the loop closes.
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
    waft_id: WaftViewId,
    metrics: Arc<Mutex<ViewMetrics>>,
    surface: Option<Arc<WaftSurfaceTarget>>,
    window: Option<Arc<dyn Window>>,
    events: AsyncMutex<mpsc::UnboundedReceiver<ViewEvent>>,
    bridge: MainBridge,
}

impl WaftView {
    pub(crate) fn new(
        waft_id: WaftViewId,
        metrics: Arc<Mutex<ViewMetrics>>,
        surface: Option<Arc<WaftSurfaceTarget>>,
        window: Option<Arc<dyn Window>>,
        events: mpsc::UnboundedReceiver<ViewEvent>,
        bridge: MainBridge,
    ) -> Self {
        Self {
            id: ViewId::new(waft_id.0),
            waft_id,
            metrics,
            surface,
            window,
            events: AsyncMutex::new(events),
            bridge,
        }
    }
}

#[async_trait]
impl View for WaftView {
    fn id(&self) -> ViewId {
        self.id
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

    async fn next_event(&self) -> Option<ViewEvent> {
        self.events.lock().await.recv().await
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
        if let Some(frame) = self
            .bridge
            .query(|tx| MainCmd::Window(self.waft_id, WindowCmd::Frame(tx)))
        {
            *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
            return frame;
        }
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
        if let Some(v) = self
            .bridge
            .query(|tx| MainCmd::Window(self.waft_id, WindowCmd::IsMaximized(tx)))
        {
            self.caches.maximized.store(v, Ordering::Release);
            return v;
        }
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
        if let Some(v) = self
            .bridge
            .query(|tx| MainCmd::Window(self.waft_id, WindowCmd::IsFullscreen(tx)))
        {
            self.caches.fullscreen.store(v, Ordering::Release);
            return v;
        }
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
