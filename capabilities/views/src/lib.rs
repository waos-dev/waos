//! Runner-agnostic GUI display, view, window, and input capability (`waos-cap-views`).
//!
//! Zero Wasmtime, zero `waft`, and zero `wgpu` dependencies:
//! - `Display` / `DisplayHandle`: capability bound at `/svc/views.display` for requesting views
//!   (sync `request_view` + async `view_changes` stream) and observing screens.
//! - `View` / `ViewHandle`: pixel surface + input/metrics/frame-pacing stream with live revocation.
//! - `Window` / `WindowHandle`: optional desktop chrome around a `View` (`view.window()`).
//! - `SimulatedDisplay`: deterministic in-memory implementation for headless tests.

mod handle;
mod key_reply;
mod queue;
mod simulated;
mod text_input;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{mpsc, watch};
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, Object, RevokeGate};

pub use handle::{
    DisplayHandle, ScreenChangesStream, TextInputHandle, ViewChangeHandle, ViewChangesStream,
    ViewEventsStream, ViewHandle, WindowHandle,
};
pub use key_reply::{KeyHandledFuture, KeyInput, KeyReply};
pub use queue::{
    MAX_QUEUED_EVENTS, QueueClosed, ViewEventReceiver, ViewEventSender, view_event_channel,
};
pub use simulated::{SimulatedDisplay, SimulatedViewControl, SimulatedWindowSnapshot};
pub use text_input::{
    NumberFormat, PixelRect, TextAffinity, TextCapitalization, TextEditingValue, TextInput,
    TextInputAction, TextInputConfiguration, TextInputType, TextRange, TextSelection,
};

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

/// Unique identifier for a `request_view` call, matched against `ViewChange::Added` / `RequestFailed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(u64);

impl RequestId {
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

/// Physical pixel insets on each edge of a `View` (safe area / system bars / IME keyboard).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

/// Physical geometry, DPI scale, and system insets of a `View`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewMetrics {
    /// Physical pixel width.
    pub width: u32,
    /// Physical pixel height.
    pub height: u32,
    /// Physical pixels per logical point (DPI scale factor).
    pub scale: f64,
    /// Safe-area padding covered by status bar, notch, or navigation bar (physical pixels).
    pub padding: Insets,
    /// Insets completely occluded by transient system UI such as an on-screen keyboard (physical pixels).
    pub view_insets: Insets,
}

impl Default for ViewMetrics {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            scale: 1.0,
            padding: Insets::default(),
            view_insets: Insets::default(),
        }
    }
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

/// Desktop window creation options passed to `Display::request_view`.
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

/// Input device producing a pointer event (matches Flutter's `PointerDeviceKind`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerDeviceKind {
    #[default]
    Mouse,
    Touch,
    Stylus,
    InvertedStylus,
    Trackpad,
    Unknown,
}

/// Lifecycle phase of a pointer, touch, or stylus contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
    Enter,
    Leave,
}

/// Contact geometry and stylus pose (matches Flutter `PointerData` and W3C Pointer Events).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerContact {
    pub pressure: f64,
    pub pressure_min: f64,
    pub pressure_max: f64,
    pub distance: f64,
    pub distance_max: f64,
    pub radius_major: f64,
    pub radius_minor: f64,
    pub orientation: f64,
    pub tilt: f64,
}

impl Default for PointerContact {
    fn default() -> Self {
        Self {
            pressure: 1.0,
            pressure_min: 1.0,
            pressure_max: 1.0,
            distance: 0.0,
            distance_max: 0.0,
            radius_major: 0.0,
            radius_minor: 0.0,
            orientation: 0.0,
            tilt: 0.0,
        }
    }
}

/// High-rate intermediate sample coalesced between frames (e.g. iOS `coalescedTouches`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerSample {
    pub x: f64,
    pub y: f64,
    pub pressure: f64,
    pub timestamp_ns: u64,
}

/// Pointer movement, click, touch, or stylus event in logical view coordinates (top-left origin, y down).
#[derive(Clone, Debug, PartialEq)]
pub struct PointerEvent {
    pub phase: PointerPhase,
    pub device_kind: PointerDeviceKind,
    /// Opaque device identifier (e.g. distinct mouse vs stylus vs touchscreen `0`).
    pub device_id: u32,
    /// Opaque contact/pointer identifier, unique within the receiving app for its lifetime.
    pub pointer_id: u32,
    pub x: f64,
    pub y: f64,
    /// Bitmask of currently pressed buttons (bit 0 = primary, bit 1 = secondary, bit 2 = middle).
    pub buttons: u32,
    pub contact: PointerContact,
    /// Optional high-rate intermediate samples leading up to this event, in chronological order.
    pub samples: Vec<PointerSample>,
    /// Monotonic timestamp in nanoseconds.
    pub timestamp_ns: u64,
}

/// Two-dimensional delta in logical points or scroll lines.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Delta2D {
    pub x: f64,
    pub y: f64,
}

/// Scroll displacement along viewport axes (`+y` scrolls the viewport down / towards content end,
/// matching W3C `WheelEvent` and Flutter `PointerScrollEvent`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollDelta {
    Lines(Delta2D),
    Pixels(Delta2D),
}

/// Origin of a scroll event so guests can preserve native OS momentum or run their own fling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollSource {
    Wheel,
    Trackpad,
    Momentum,
}

/// Lifecycle phase of a continuous trackpad scroll, pinch, or rotation gesture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GesturePhase {
    #[default]
    None,
    Started,
    Moved,
    Ended,
    Cancelled,
}

/// Discrete wheel or continuous trackpad / momentum scroll event at `(x, y)` in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollEvent {
    pub x: f64,
    pub y: f64,
    pub delta: ScrollDelta,
    pub source: ScrollSource,
    pub phase: GesturePhase,
    pub timestamp_ns: u64,
}

/// Trackpad pinch magnification step at `(x, y)` in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinchEvent {
    pub x: f64,
    pub y: f64,
    pub delta: f64,
    pub phase: GesturePhase,
    pub timestamp_ns: u64,
}

/// Trackpad rotation step at `(x, y)` in logical points (clockwise radians).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RotateEvent {
    pub x: f64,
    pub y: f64,
    pub delta: f64,
    pub phase: GesturePhase,
    pub timestamp_ns: u64,
}

/// Key event transition kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Down,
    Up,
    Repeat,
}

/// Keyboard input event carrying USB HID `physical` and Flutter/Unicode `logical` codes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub timestamp_ns: u64,
    pub kind: KeyKind,
    /// USB HID usage code (usage page in high 16 bits, e.g. `0x0007_0004` for US `A`).
    pub physical: u64,
    /// Character code point under current layout, or Flutter logical key id for named keys.
    pub logical: u64,
    /// UTF-8 text produced by this key press, if any (None on `Up`).
    pub character: Option<String>,
    /// True if synthesized by the platform to keep modifier/key state consistent.
    pub synthesized: bool,
}

/// Ordered event delivered on a `View`.
#[derive(Debug)]
pub enum ViewEvent {
    /// A screen refresh is ready for the view to render and `present()`.
    Frame { timestamp_ns: u64 },
    /// View size, DPI scale, or insets changed.
    Metrics(ViewMetrics),
    /// Pointer movement, click, touch, or stylus contact.
    Pointer(PointerEvent),
    /// Mouse wheel, trackpad pan, or OS-driven scroll momentum.
    Scroll(ScrollEvent),
    /// Trackpad pinch magnification step.
    Pinch(PinchEvent),
    /// Trackpad rotation step.
    Rotate(RotateEvent),
    /// Touch on a trackpad cancelled ongoing scroll inertia.
    ScrollInertiaCancel,
    /// Keyboard press, repeat, or release paired with its one-shot [`KeyReply`].
    Key(KeyInput),
    /// Input focus gained (`true`) or lost (`false`).
    Focus(bool),
    /// An input method updated the editing text, selection, or composing range.
    TextInputEditingValue(TextEditingValue),
    /// The user triggered a configured text-input action (e.g. Done, Search, Newline).
    TextInputAction(TextInputAction),
    /// The host closed the active text-input connection.
    TextInputClosed,
    /// User asked to close the view/window.
    CloseRequested,
    /// User asked to go back (e.g. Android Back button or gesture) while this view declared
    /// `set_handles_back(true)`.
    PopRoute,
    /// Window chrome state (frame, maximized, fullscreen) changed.
    WindowChanged,
}

/// Lifecycle change across a `Display`'s views.
pub enum ViewChange {
    /// A view arrived in response to `request_view` (or assigned by the shell).
    Added(Arc<dyn View>),
    /// A view was closed or removed by the shell; its event stream has ended.
    Removed(ViewId),
    /// A `request_view` call could not be fulfilled.
    RequestFailed {
        request_id: RequestId,
        error: ViewError,
    },
}

/// Underlying display implementation (host `waft` shell or `SimulatedDisplay`).
pub trait Display: Send + Sync + 'static {
    /// Synchronously submits a request for a new `View`. The resulting view arrives via
    /// `subscribe_view_changes()` as `ViewChange::Added` carrying the returned `RequestId`
    /// (or `ViewChange::RequestFailed`).
    fn request_view(&self, config: ViewConfig) -> Result<RequestId, ViewError>;

    /// Currently active views on this display.
    fn views(&self) -> Vec<Arc<dyn View>>;

    /// Subscribes to subsequent view lifecycle changes (`Added` / `Removed` / `RequestFailed`).
    fn subscribe_view_changes(&self) -> mpsc::UnboundedReceiver<ViewChange>;

    /// Snapshot of currently connected screens.
    fn screens(&self) -> Vec<ScreenInfo>;

    /// Subscribes to subsequent screen-layout changes (coalescing watch channel).
    fn subscribe_screen_changes(&self) -> watch::Receiver<u64>;
}

/// Underlying view implementation (pixel surface + input/frame event stream).
pub trait View: Send + Sync + 'static {
    fn id(&self) -> ViewId;

    fn request_id(&self) -> RequestId;

    fn initial_data(&self) -> Option<String> {
        None
    }

    fn metrics(&self) -> ViewMetrics;

    /// Desktop window holding this view, if any (`None` on mobile tabs or embedded surfaces).
    fn window(&self) -> Option<Arc<dyn Window>>;

    /// Optional opaque GPU surface target (`Object::from(target: Arc<dyn SurfaceTarget>)`).
    fn surface_target(&self) -> Option<Object> {
        None
    }

    /// Requests a `ViewEvent::Frame` on the next screen refresh.
    fn request_frame(&self);

    /// Presents the frame most recently rendered to this view's surface.
    fn present(&self);

    /// Sets the pointer cursor style using a CSS/W3C cursor name (e.g. `"default"`, `"pointer"`).
    fn set_cursor(&self, cursor: &str);

    /// Declares whether this view currently handles system Back navigation internally.
    fn set_handles_back(&self, _handles: bool) {}

    /// Platform IME / soft-keyboard controller for this view, if supported by the host.
    fn text_input(&self) -> Option<Arc<dyn TextInput>> {
        None
    }

    /// Takes the ordered `ViewEvent` stream (single-reader: returns `None` on subsequent calls).
    fn take_events(&self) -> Option<ViewEventReceiver>;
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

/// Per-app factory producing an isolated [`Display`] capability for each `app_id`.
///
/// Decouples windowing mode (single-process independent windows, composed shell container, or
/// macOS per-app child `.app` window processes) from `System`, `AppManager`, and WIT bridges.
pub trait DisplayFactory: Send + Sync + 'static {
    fn display_for(&self, app_id: &str) -> Arc<dyn Display>;
}

struct SharedDisplayFactory(Arc<dyn Display>);

impl DisplayFactory for SharedDisplayFactory {
    fn display_for(&self, _app_id: &str) -> Arc<dyn Display> {
        self.0.clone()
    }
}

/// Summary of a top-level managed guest window across apps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedWindow {
    pub app_id: String,
    pub view_id: ViewId,
    pub title: String,
    pub focused: bool,
}

/// Host/shell window management capability (focus, close, enumerate guest windows across apps).
pub trait WindowManager: Send + Sync + 'static {
    fn windows(&self) -> Vec<ManagedWindow>;
    fn focus(&self, view_id: ViewId);
    fn close(&self, view_id: ViewId);
    fn close_app_windows(&self, app_id: &str);
}

/// `CapabilityProvider` that grants a `Display` at `/svc/views.display`.
pub struct DisplayProvider {
    factory: Arc<dyn DisplayFactory>,
}

impl DisplayProvider {
    pub fn new(display: Arc<dyn Display>) -> Self {
        Self {
            factory: Arc::new(SharedDisplayFactory(display)),
        }
    }

    pub fn from_factory(factory: Arc<dyn DisplayFactory>) -> Self {
        Self { factory }
    }
}

#[async_trait]
impl CapabilityProvider for DisplayProvider {
    fn capability(&self) -> &str {
        CAP_VIEWS_DISPLAY
    }

    async fn grant(
        &self,
        requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let display = self.factory.display_for(requester);
        let handle = Arc::new(DisplayHandle::new(display, gate.token()));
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
