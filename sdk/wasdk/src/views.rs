//! Re-exported `wasdk:views/views` interface plus a [`View`] wrapper integrating
//! `wasdk:gpu::Surface` (`waos:views/handles` + `waos:gpu/surface-handles`) and
//! `raw-window-handle` (`HasWindowHandle` / `HasDisplayHandle`) for `wasdk-wgpu`.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WebDisplayHandle, WebWindowHandle, WindowHandle,
};

pub use crate::wasdk::views::views::{
    Delta2d, GesturePhase, Insets, KeyEvent, KeyInput, KeyKind, KeyReply, Metrics, NumberFormat,
    PinchEvent, PixelRect, PointerContact, PointerDeviceKind, PointerEvent, PointerPhase,
    PointerSample, RequestFailure, RequestId, RotateEvent, ScrollDelta, ScrollEvent, ScrollSource,
    TextAffinity, TextCapitalization, TextEditingValue, TextInput, TextInputAction,
    TextInputConfiguration, TextInputType, TextRange, TextSelection, ViewChange, ViewError,
    ViewEvent, ViewId, request_view, views as raw_views, watch_views,
};

/// Guest handle to a WaOS `View`, supporting `surface()` via `waos:views/handles` +
/// `waos:gpu/surface-handles` and `raw-window-handle` registration for `wasdk-wgpu`.
#[derive(Debug)]
pub struct View {
    raw: crate::wasdk::views::views::View,
    surface: OnceLock<crate::gpu::Surface>,
}

impl View {
    pub fn new(raw: crate::wasdk::views::views::View) -> Arc<Self> {
        let view = Arc::new(Self {
            raw,
            surface: OnceLock::new(),
        });
        register_view(&view);
        view
    }

    pub fn raw(&self) -> &crate::wasdk::views::views::View {
        &self.raw
    }

    pub fn id(&self) -> ViewId {
        self.raw.id()
    }

    pub fn request_id(&self) -> RequestId {
        self.raw.request_id()
    }

    pub fn initial_data(&self) -> Option<String> {
        self.raw.initial_data()
    }

    pub fn metrics(&self) -> Metrics {
        self.raw.metrics()
    }

    pub fn window(&self) -> Option<crate::windows::Window> {
        self.raw.window()
    }

    pub fn events(&self) -> Option<crate::StreamReader<ViewEvent>> {
        self.raw.events()
    }

    pub fn request_frame(&self) {
        self.raw.request_frame();
    }

    pub fn present(&self) {
        self.raw.present();
    }

    pub fn set_cursor(&self, cursor: &str) {
        self.raw.set_cursor(cursor);
    }

    pub fn set_handles_back(&self, handles: bool) {
        self.raw.set_handles_back(handles);
    }

    pub fn text_input(&self) -> Option<TextInput> {
        self.raw.text_input()
    }

    /// Obtains this view's `wasdk:gpu::Surface` via `waos:views/handles.surface-handle`
    /// and `waos:gpu/surface-handles.from-handle`.
    pub fn surface(&self) -> crate::gpu::Surface {
        let handle = crate::os::views::handles::surface_handle(&self.raw)
            .expect("view has no GPU surface target");
        crate::os::gpu::surface_handles::from_handle(handle)
            .expect("waos:gpu/surface-handles.from_handle failed")
    }

    /// Returns a cached reference to the view's surface if created via `get_or_init_surface`.
    pub fn get_or_init_surface(&self) -> &crate::gpu::Surface {
        self.surface.get_or_init(|| self.surface())
    }
}

impl Drop for View {
    fn drop(&mut self) {
        unregister_view(self.raw.id());
    }
}

impl HasWindowHandle for View {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = raw_window_handle_of_view(self);
        // SAFETY: `self` stays registered in `view_registry` for as long as `&self` is borrowed.
        #[allow(unsafe_code)]
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for View {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Web(WebDisplayHandle::new());
        // SAFETY: `WebDisplayHandle` carries no pointers.
        #[allow(unsafe_code)]
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

/// Returns a `RawWindowHandle` identifying `view` for `wgpu::Instance::create_surface`.
pub fn raw_window_handle_of_view(view: &View) -> RawWindowHandle {
    let id = (view.id() as u32).max(1);
    let _ = NonZeroU32::new(id);
    RawWindowHandle::Web(WebWindowHandle::new(id))
}

/// Resolves a `WindowHandle` previously produced by [`raw_window_handle_of_view`] back to its [`View`].
pub fn view_of_window_handle(handle: WindowHandle<'_>) -> Option<Arc<View>> {
    let RawWindowHandle::Web(web) = handle.as_raw() else {
        return None;
    };
    view_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&web.id)
        .and_then(Weak::upgrade)
}

fn view_registry() -> &'static Mutex<HashMap<u32, Weak<View>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u32, Weak<View>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_view(view: &Arc<View>) {
    let key = (view.id() as u32).max(1);
    view_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, Arc::downgrade(view));
}

fn unregister_view(id: u64) {
    let key = (id as u32).max(1);
    view_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&key);
}
