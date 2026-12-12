//! `waos_cap_views::{View, Window}` implementations dispatching directly onto `waft::App`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use waft_embedder::ViewId as WaftViewId;
use waos_cap_gpu::surface_target_object;
use waos_cap_views::{
    Rect, RequestId, ScreenId, Size, TextInput, View, ViewEvent, ViewId, ViewMetrics, Window,
};
use waos_kernel::Object;

use super::convert::{parse_cursor, to_waft_rect, to_waft_size};
use super::display::{GuestViewCmd, WaftDisplayHub};
use super::main_thread::MainThread;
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
    waft_id: WaftViewId,
    metrics: Arc<Mutex<ViewMetrics>>,
    surface: Option<Arc<CompositionSurfaceTarget>>,
    window: Option<Arc<dyn Window>>,
    events: Mutex<Option<mpsc::UnboundedReceiver<ViewEvent>>>,
    events_taken: Arc<AtomicBool>,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
}

impl WaftView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        waft_id: WaftViewId,
        request_id: RequestId,
        initial_data: Option<String>,
        metrics: Arc<Mutex<ViewMetrics>>,
        surface: Option<Arc<CompositionSurfaceTarget>>,
        window: Option<Arc<dyn Window>>,
        events: mpsc::UnboundedReceiver<ViewEvent>,
        events_taken: Arc<AtomicBool>,
        view_tx: mpsc::UnboundedSender<GuestViewCmd>,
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
            events_taken,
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
        let _ = self.view_tx.send(GuestViewCmd::RequestFrame(self.waft_id));
    }

    fn present(&self) {
        if let Some(surface) = &self.surface {
            surface.present();
        }
    }

    fn set_cursor(&self, cursor: &str) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::SetCursor(self.waft_id, parse_cursor(cursor)));
    }

    fn set_handles_back(&self, handles: bool) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::SetHandlesBack(self.waft_id, handles));
    }

    fn text_input(&self) -> Option<Arc<dyn TextInput>> {
        Some(Arc::new(WaftTextInput::new(
            self.waft_id,
            self.view_tx.clone(),
        )))
    }

    fn take_events(&self) -> Option<mpsc::UnboundedReceiver<ViewEvent>> {
        let rx = self.events.lock().unwrap_or_else(|p| p.into_inner()).take();
        if rx.is_some() {
            self.events_taken.store(true, Ordering::Release);
        }
        rx
    }
}

pub struct WaftWindow {
    waft_id: WaftViewId,
    main: MainThread,
    hub: Arc<WaftDisplayHub>,
    caches: WindowCaches,
}

impl WaftWindow {
    pub fn new(
        waft_id: WaftViewId,
        main: MainThread,
        hub: Arc<WaftDisplayHub>,
        caches: WindowCaches,
    ) -> Self {
        Self {
            waft_id,
            main,
            hub,
            caches,
        }
    }

    fn with_window(&self, act: impl FnOnce(&waft_embedder::WindowRef) + Send + 'static) {
        let id = self.waft_id;
        let _ = self.main.dispatch(move |app| {
            if let Some(w) = app.platform().view(id).and_then(|v| v.window()) {
                act(&w);
            }
        });
    }
}

impl Window for WaftWindow {
    fn frame(&self) -> Rect {
        *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_frame(&self, frame: Rect) {
        *self.caches.frame.lock().unwrap_or_else(|p| p.into_inner()) = frame;
        self.with_window(move |w| w.set_frame(to_waft_rect(frame), None));
    }

    fn set_title(&self, title: &str) {
        let title = title.to_owned();
        self.hub.set_window_title(self.waft_id, title.clone());
        self.with_window(move |w| w.set_title(&title));
    }

    fn set_min_size(&self, size: Option<Size>) {
        self.with_window(move |w| {
            if let Some(limits) = w.size_limits() {
                limits.set_min_size(size.map(to_waft_size));
            }
        });
    }

    fn set_max_size(&self, size: Option<Size>) {
        self.with_window(move |w| {
            if let Some(limits) = w.size_limits() {
                limits.set_max_size(size.map(to_waft_size));
            }
        });
    }

    fn show(&self) {
        self.with_window(|w| w.show());
    }

    fn hide(&self) {
        self.with_window(|w| w.hide());
    }

    fn close(&self) {
        self.with_window(|w| w.close());
    }

    fn drag(&self) {
        self.with_window(|w| w.drag());
    }

    fn is_maximized(&self) -> bool {
        self.caches.maximized.load(Ordering::Acquire)
    }

    fn set_maximized(&self, maximized: bool) {
        self.with_window(move |w| w.set_maximized(maximized));
    }

    fn set_minimized(&self, minimized: bool) {
        self.with_window(move |w| w.set_minimized(minimized));
    }

    fn is_fullscreen(&self) -> bool {
        self.caches.fullscreen.load(Ordering::Acquire)
    }

    fn set_fullscreen(&self, fullscreen: bool, screen: Option<ScreenId>) {
        self.with_window(move |w| {
            w.set_fullscreen(fullscreen, screen.map(|s| waft_embedder::ScreenId(s.raw())));
        });
    }

    fn activate(&self) {
        self.with_window(|w| {
            w.show();
            w.activate();
        });
    }
}
