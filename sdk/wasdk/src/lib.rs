//! Guest-side WebAssembly SDK (`wasdk`) for WaOS4.
//!
//! Exposes WIT bindings for `wasdk:views/{windows,screens,views}`, `waos:views/handles`,
//! `wasdk:fonts/fonts`, `wasdk:gpu`, and `waos:gpu/surface-handles`, plus `raw-window-handle`
//! registration for `wasdk-wgpu`.

pub mod keys;
pub mod process;

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WebDisplayHandle, WebWindowHandle, WindowHandle,
};

wit_bindgen::generate!({
    inline: "
        package wasdk:guest-sdk;
        world sdk {
            import wasi:clocks/monotonic-clock@0.3.0;
            import wasi:filesystem/types@0.3.0;
            import wasi:filesystem/preopens@0.3.0;
            import wasdk:file-watcher/watcher@0.1.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
            import waos:kernel/pipe@0.1.0;
            import waos:kernel/process@0.1.0;
            import waos:permissions/broker@0.1.0;
            import waos:terminal/control@0.1.0;
            import waos:terminal/pty@0.1.0;
            import wasdk:views/windows@0.1.0;
            import wasdk:views/screens@0.1.0;
            import wasdk:views/views@0.1.0;
            import waos:views/handles@0.1.0;
            import wasdk:fonts/fonts@0.1.0;
            import wasdk:system/system@0.1.0;
            import wasdk:data-transfer/transfer@0.1.0;
            import wasdk:clipboard/clipboard@0.1.0;
            import wasdk:file-picker/picker@0.1.0;
            import wasdk:audio/audio@1.0.0;
            import wasdk:gpu/types@1.0.0;
            import wasdk:gpu/gpu@1.0.0;
            import waos:gpu/surface-handles@0.1.0;
        }
    ",
    path: [
        "../../bridges/wasi-clocks/wit/wasi-clocks",
        "../../bridges/wasi-fs/wit/wasi-filesystem",
        "../../bridges/waos-file-watcher/wit/wasdk-file-watcher",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/waos-permissions/wit/waos-permissions",
        "../../bridges/waos-terminal/wit/waos-terminal",
        "../../bridges/waos-views/wit/wasdk-views",
        "../../bridges/waos-views/wit/waos-views-handles",
        "../../bridges/waos-fonts/wit/wasdk-fonts",
        "../../bridges/waos-system/wit/wasdk-system",
        "../../bridges/waos-data-transfer/wit/wasdk-data-transfer",
        "../../bridges/waos-clipboard/wit/wasdk-clipboard",
        "../../bridges/waos-file-picker/wit/wasdk-file-picker",
        "../../bridges/waos-audio/wit/wasdk-audio",
        "../../bridges/waos-gpu/wit/wasdk-gpu",
        "../../bridges/waos-gpu/wit/waos-gpu-surface",
    ],
    generate_all,
    sync: [
        "import:wasdk:gpu/gpu@1.0.0#[method]device.poll",
        "import:wasdk:gpu/gpu@1.0.0#[method]device.pop-error-scope",
    ],
});

pub use waos::gpu::surface_handles;
pub use waos::kernel::{handles, namespace, pipe};
pub use waos::permissions::broker as permissions;
pub use waos::terminal::{control as terminal_control, pty as terminal_pty};
pub use waos::views::handles as view_handles;
pub use wasdk::audio::audio;
pub use wasdk::clipboard::clipboard;
pub use wasdk::data_transfer::transfer as data_transfer;
pub use wasdk::file_picker::picker as file_picker;
pub use wasdk::file_watcher::watcher as file_watcher;
pub use wasdk::fonts::fonts;
pub use wasdk::gpu::gpu;
pub use wasdk::gpu::types as gpu_types;
pub use wasdk::system::system;
pub use wasdk::views::screens;
pub use wasdk::views::windows;
pub use wasdk_macros::main;
pub use wasi::filesystem::preopens;
pub use wasi::filesystem::types as filesystem;
pub use wit_bindgen::rt::async_support::{
    FutureReader, FutureWriter, StreamReader, StreamResult, StreamWriter, block_on,
    spawn_local as spawn, yield_async, yield_blocking,
};

/// Suspends the current guest task for `duration` using `wasi:clocks/monotonic-clock`.
pub async fn sleep(duration: std::time::Duration) {
    let nanos = duration.as_nanos().min(u128::from(u64::MAX)) as u64;
    wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

/// Hidden runtime entry helpers expanded by `#[wasdk::main]`.
#[doc(hidden)]
pub mod __entry {
    use std::fmt::Display;
    use std::future::Future;

    pub trait ProgramOutcome {
        fn report(self, name: &str);
    }

    impl ProgramOutcome for () {
        fn report(self, _name: &str) {}
    }

    impl<E: Display> ProgramOutcome for Result<(), E> {
        fn report(self, name: &str) {
            if let Err(error) = self {
                eprintln!("{name}: {error}");
                std::process::exit(1);
            }
        }
    }

    pub fn run_program<F, O>(program: fn() -> F, name: &str)
    where
        F: Future<Output = O>,
        O: ProgramOutcome,
    {
        crate::block_on(program()).report(name);
    }
}

/// Re-exported `wasdk:views/views` interface plus a `View` wrapper carrying `raw-window-handle`
/// and `wasdk:gpu::Surface` integration.
pub mod views {
    use std::sync::{Arc, OnceLock};

    pub use crate::wasdk::views::views::{
        Insets, KeyEvent, KeyKind, Metrics, PointerEvent, RequestFailure, RequestId, ViewChange,
        ViewError, ViewEvent, ViewId, request_view, views as raw_views, watch_views,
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
            crate::register_view(&view);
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

        /// Obtains this view's `wasdk:gpu::Surface` via `waos:views/handles.surface-handle`
        /// and `waos:gpu/surface-handles.from-handle`.
        pub fn surface(&self) -> crate::gpu::Surface {
            let handle = crate::view_handles::surface_handle(&self.raw)
                .expect("view has no GPU surface target");
            crate::surface_handles::from_handle(handle)
                .expect("waos:gpu/surface-handles.from_handle failed")
        }

        /// Returns a cached reference to the view's surface if created via `get_or_init_surface`.
        pub fn get_or_init_surface(&self) -> &crate::gpu::Surface {
            self.surface.get_or_init(|| self.surface())
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            crate::unregister_view(self.raw.id());
        }
    }
}

fn view_registry() -> &'static Mutex<HashMap<u32, std::sync::Weak<views::View>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u32, std::sync::Weak<views::View>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_view(view: &Arc<views::View>) {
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

/// Returns a `RawWindowHandle` identifying `view` for `wgpu::Instance::create_surface`.
pub fn raw_window_handle_of_view(view: &views::View) -> RawWindowHandle {
    let id = (view.id() as u32).max(1);
    let _ = NonZeroU32::new(id);
    RawWindowHandle::Web(WebWindowHandle::new(id))
}

impl HasWindowHandle for views::View {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = raw_window_handle_of_view(self);
        // SAFETY: `self` stays registered in `view_registry` for as long as `&self` is borrowed.
        #[allow(unsafe_code)]
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for views::View {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Web(WebDisplayHandle::new());
        // SAFETY: `WebDisplayHandle` carries no pointers.
        #[allow(unsafe_code)]
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

/// Resolves a `WindowHandle` previously produced by [`raw_window_handle_of_view`] back to its `View`.
pub fn view_of_window_handle(handle: WindowHandle<'_>) -> Option<Arc<views::View>> {
    let RawWindowHandle::Web(web) = handle.as_raw() else {
        return None;
    };
    view_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&web.id)
        .and_then(std::sync::Weak::upgrade)
}
