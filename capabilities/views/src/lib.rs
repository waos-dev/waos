//! Runner-agnostic GUI display, view, window, and input capability (`waos-cap-views`).
//!
//! Zero Wasmtime, zero `waft`, and zero `wgpu` dependencies:
//! - `Display`: capability bound at `/svc/views.display` for requesting views and observing screens.
//! - `View` / `ViewHandle`: pixel surface + input/metrics/frame-pacing stream with live revocation.
//! - `Window` / `WindowHandle`: optional desktop chrome around a `View` (`view.window()`).
//! - `SimulatedDisplay`: deterministic in-memory implementation for headless tests.

mod handle;
mod simulated;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, Object, RevokeGate};

pub use handle::{DisplayHandle, ViewHandle, WindowHandle};
pub use simulated::{SimulatedDisplay, SimulatedViewControl, SimulatedWindowSnapshot};

/// Permission capability identifier for opening views and inspecting screens (`/svc/views.display`).
pub const CAP_VIEWS_DISPLAY: &str = "views.display";

/// Unique identifier for a `View` within a `Display`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewId(u64);

impl ViewId {
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Unique identifier for a physical/virtual `Screen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScreenId(u64);

impl ScreenId {
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Logical 2D point (top-left origin, y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// Logical 2D size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// Logical 2D rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}

/// Physical geometry and DPI scale of a `View`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewMetrics {
    /// Physical pixel width.
    pub width: u32,
    /// Physical pixel height.
    pub height: u32,
    /// Physical pixels per logical point (DPI scale factor).
    pub scale: f64,
}

/// Physical and logical geometry of a monitor/screen.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenInfo {
    pub id: ScreenId,
    pub name: String,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale: f64,
    /// Refresh rate in millihertz (e.g. `60_000` for 60 Hz; `0` if unknown).
    pub refresh_rate_mhz: u32,
    pub frame: Rect,
    pub visible_frame: Rect,
}

/// Desktop window creation options attached to a `ViewConfig`.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub title: String,
    pub size: Option<Size>,
    pub position: Option<Point>,
    pub decorations: bool,
    pub resizable: bool,
    pub visible: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: String::new(),
            size: None,
            position: None,
            decorations: true,
            resizable: true,
            visible: true,
        }
    }
}

/// Configuration for requesting a new `View`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewConfig {
    pub window: Option<WindowConfig>,
    pub initial_data: Option<String>,
}

/// Pointer input phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
    Enter,
    Leave,
    Scroll,
}

/// Pointer input event in logical view coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerEvent {
    pub phase: PointerPhase,
    pub pointer_id: u32,
    pub x: f64,
    pub y: f64,
    /// Bitmask of currently pressed buttons (bit 0 = primary, bit 1 = secondary, bit 2 = middle).
    pub buttons: u32,
    /// Scroll delta in logical points (non-zero when `phase == PointerPhase::Scroll`).
    pub scroll_dx: f64,
    pub scroll_dy: f64,
    /// Monotonic timestamp in nanoseconds.
    pub timestamp_ns: u64,
}

/// Keyboard input event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub pressed: bool,
    pub repeat: bool,
    /// W3C KeyboardEvent `code` (e.g. `"KeyA"`, `"Enter"`, `"Escape"`).
    pub code: String,
    /// W3C KeyboardEvent `key` (e.g. `"a"`, `"Enter"`, `"Shift"`).
    pub key: String,
    /// UTF-8 text produced by this key press, if any.
    pub text: Option<String>,
    /// Modifier bitmask: 1=Shift, 2=Control, 4=Alt, 8=Meta.
    pub modifiers: u32,
    pub timestamp_ns: u64,
}

/// Ordered event delivered on a `View`.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewEvent {
    /// A screen refresh is ready for the view to render and `present()`.
    Frame { timestamp_ns: u64 },
    /// View size or DPI scale changed.
    Metrics(ViewMetrics),
    /// Pointer movement, click, or scroll.
    Pointer(PointerEvent),
    /// Keyboard press or release.
    Key(KeyEvent),
    /// Committed IME / text input.
    TextInput(String),
    /// Input focus gained (`true`) or lost (`false`).
    Focus(bool),
    /// User asked to close the view/window.
    CloseRequested,
}

/// Underlying display implementation (host `waft` shell or `SimulatedDisplay`).
#[async_trait]
pub trait Display: Send + Sync + 'static {
    /// Requests a new `View` from the shell/compositor.
    async fn request_view(&self, config: ViewConfig) -> Result<Arc<dyn View>, ViewError>;

    /// Snapshot of currently connected screens.
    fn screens(&self) -> Vec<ScreenInfo>;

    /// Monotonic change counter for `screens()`.
    fn screens_revision(&self) -> u64;

    /// Waits until `screens_revision()` differs from `seen`.
    async fn wait_screens_change(&self, seen: u64) -> Result<u64, ViewError>;
}

/// Underlying view implementation (pixel surface + input/frame event stream).
#[async_trait]
pub trait View: Send + Sync + 'static {
    fn id(&self) -> ViewId;

    fn metrics(&self) -> ViewMetrics;

    /// Desktop window holding this view, if any (`None` on mobile tabs or embedded surfaces).
    fn window(&self) -> Option<Arc<dyn Window>>;

    /// Optional opaque GPU surface target (e.g. `Object::from(target: Arc<dyn SurfaceTarget>)`
    /// consumed by `waos-bridge-waos-gpu`).
    fn surface_target(&self) -> Option<Object> {
        None
    }

    /// Requests a `ViewEvent::Frame` on the next screen refresh.
    fn request_frame(&self);

    /// Presents the frame most recently rendered to this view's surface.
    fn present(&self);

    /// Sets the pointer cursor style using a CSS/W3C cursor name (e.g. `"default"`, `"pointer"`, `"text"`).
    fn set_cursor(&self, cursor: &str);

    /// Waits for the next ordered `ViewEvent`, or `None` when the view is closed.
    async fn next_event(&self) -> Option<ViewEvent>;
}

/// Underlying desktop window chrome around a `View`.
pub trait Window: Send + Sync + 'static {
    fn frame(&self) -> Rect;
    fn set_frame(&self, frame: Rect);
    fn set_title(&self, title: &str);
    fn set_min_size(&self, size: Option<Size>);
    fn set_max_size(&self, size: Option<Size>);
    fn show(&self);
    fn hide(&self);
    fn close(&self);
    fn drag(&self);
    fn is_maximized(&self) -> bool;
    fn set_maximized(&self, maximized: bool);
    fn set_minimized(&self, minimized: bool);
    fn is_fullscreen(&self) -> bool;
    fn set_fullscreen(&self, fullscreen: bool, screen: Option<ScreenId>);
    fn activate(&self);
}

/// `CapabilityProvider` that grants a `Display` at `/svc/views.display`.
pub struct DisplayProvider {
    display: Arc<dyn Display>,
}

impl DisplayProvider {
    pub fn new(display: Arc<dyn Display>) -> Self {
        Self { display }
    }
}

#[async_trait]
impl CapabilityProvider for DisplayProvider {
    fn capability(&self) -> &str {
        CAP_VIEWS_DISPLAY
    }

    async fn grant(&self, _request: &PermissionRequest) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(DisplayHandle::new(self.display.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_VIEWS_DISPLAY), handle)
            .with_revoke(gate))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewError {
    Unsupported,
    Closed,
    Revoked,
    Failed(String),
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ViewError::Unsupported => f.write_str("views are not supported in this environment"),
            ViewError::Closed => f.write_str("view is closed"),
            ViewError::Revoked => f.write_str("view capability revoked"),
            ViewError::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ViewError {}
