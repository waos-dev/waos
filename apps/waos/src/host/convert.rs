//! Pure conversions between Waft (`waft-embedder`, `waft-gestures`, `waft-services`) and
//! `waos-cap-views` types.

use std::sync::Mutex;
use std::time::Duration;

use waft::PointerEvent as WaftPointerEvent;
use waft_embedder::{
    IconImage, KeyData, KeyEventType, PlatformRef, PointerDeviceKind as WaftPointerDeviceKind,
    ScrollMomentumPhase, ViewPadding, WindowConfig as WaftWindowConfig,
};
use waft_services::{SystemMouseCursor, SystemMouseCursors};
use waos_cap_views::{
    GesturePhase, Insets, KeyEvent, KeyKind, Point, PointerContact, PointerDeviceKind,
    PointerEvent, PointerPhase, Rect, ScreenId, ScreenInfo, Size, ViewMetrics, WindowConfig,
};

pub(crate) fn snapshot_screens(platform: &PlatformRef) -> Vec<ScreenInfo> {
    let Some(screens) = platform.screens() else {
        return Vec::new();
    };
    screens
        .screens()
        .into_iter()
        .map(|s| ScreenInfo {
            id: ScreenId::new(s.id.0),
            name: s.name,
            physical_width: (s.frame.width() * s.scale).round().max(0.0) as u32,
            physical_height: (s.frame.height() * s.scale).round().max(0.0) as u32,
            scale: s.scale,
            refresh_rate_mhz: s
                .refresh_rate
                .map(|hz| (hz * 1000.0).round().max(0.0) as u32)
                .unwrap_or(0),
            frame: from_waft_rect(s.frame),
            visible_frame: from_waft_rect(s.visible_frame),
        })
        .collect()
}

pub(crate) fn from_waft_metrics(m: waft_embedder::ViewMetrics) -> ViewMetrics {
    ViewMetrics {
        width: m.physical_size[0].round().max(0.0) as u32,
        height: m.physical_size[1].round().max(0.0) as u32,
        scale: m.device_pixel_ratio,
        padding: from_waft_padding(m.padding),
        view_insets: from_waft_padding(m.view_insets),
    }
}

fn from_waft_padding(p: ViewPadding) -> Insets {
    Insets {
        top: p.top,
        right: p.right,
        bottom: p.bottom,
        left: p.left,
    }
}

pub(crate) fn from_waft_rect(r: waft_embedder::Rect) -> Rect {
    Rect {
        origin: Point {
            x: r.left,
            y: r.top,
        },
        size: Size {
            width: r.width(),
            height: r.height(),
        },
    }
}

pub(crate) fn to_waft_rect(r: Rect) -> waft_embedder::Rect {
    waft_embedder::Rect::from_ltwh(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

pub(crate) fn to_waft_size(s: Size) -> waft_embedder::Size {
    waft_embedder::Size::new(s.width, s.height)
}

pub(crate) fn decode_icon_image(png_bytes: &[u8]) -> Option<IconImage> {
    let img = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(IconImage {
        width,
        height,
        rgba: rgba.into_raw().into(),
        template: false,
    })
}

pub(crate) fn to_waft_window_config(cfg: Option<WindowConfig>) -> WaftWindowConfig {
    let mut out = WaftWindowConfig::default();
    if let Some(w) = cfg {
        out.title = w.title;
        if let Some(size) = w.size {
            out.size = [size.width, size.height];
        }
        if let Some(pos) = w.position {
            out.position = Some([pos.x, pos.y]);
        }
        out.decorations = w.decorations;
        out.resizable = w.resizable;
        out.visible = w.visible;
    }
    out
}

pub(crate) fn from_waft_device_kind(kind: WaftPointerDeviceKind) -> PointerDeviceKind {
    match kind {
        WaftPointerDeviceKind::Mouse => PointerDeviceKind::Mouse,
        WaftPointerDeviceKind::Touch => PointerDeviceKind::Touch,
        WaftPointerDeviceKind::Stylus => PointerDeviceKind::Stylus,
        WaftPointerDeviceKind::InvertedStylus => PointerDeviceKind::InvertedStylus,
        WaftPointerDeviceKind::Trackpad => PointerDeviceKind::Trackpad,
        WaftPointerDeviceKind::Unknown => PointerDeviceKind::Unknown,
    }
}

/// Aligns platform embedder event timestamps (Android `System.nanoTime()`, iOS
/// `UITouch.timestamp`, desktop `winit` elapsed) onto WaOS's `HostClock` monotonic domain while
/// preserving exact hardware inter-event deltas for gesture velocity tracking.
#[derive(Default)]
pub struct EventClock {
    offset_ns: Mutex<Option<i128>>,
}

impl EventClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn to_host_nanos(&self, raw: Duration, host_now_nanos: u64) -> u64 {
        let raw_ns = raw.as_nanos() as i128;
        if raw_ns == 0 {
            return host_now_nanos;
        }
        let mut guard = self.offset_ns.lock().unwrap_or_else(|p| p.into_inner());
        let offset = *guard.get_or_insert_with(|| i128::from(host_now_nanos) - raw_ns);
        (raw_ns + offset).clamp(0, i128::from(u64::MAX)) as u64
    }
}

pub(crate) fn from_momentum_phase(phase: ScrollMomentumPhase) -> GesturePhase {
    match phase {
        ScrollMomentumPhase::Started => GesturePhase::Started,
        ScrollMomentumPhase::Moved => GesturePhase::Moved,
        ScrollMomentumPhase::Ended => GesturePhase::Ended,
        ScrollMomentumPhase::Cancelled => GesturePhase::Cancelled,
    }
}

/// Translates a Waft widget-local pointer lifecycle event (`Enter`/`Exit`/`Hover`/`Move`/`Down`/
/// `Up`/`Cancel`) into a WaOS [`PointerEvent`] using caller-assigned opaque `device_id` and
/// `pointer_id`. Scroll and trackpad gesture events are handled separately by [`super::InputRouter`].
pub fn from_gesture_pointer(
    event: &WaftPointerEvent,
    device_id: u32,
    pointer_id: u32,
) -> Option<PointerEvent> {
    let device_kind = from_waft_device_kind(event.kind());
    let timestamp_ns = event.time_stamp().as_nanos() as u64;

    macro_rules! build {
        ($phase:expr, $e:expr) => {{
            let pos = $e.local_position();
            PointerEvent {
                phase: $phase,
                device_kind,
                device_id,
                pointer_id,
                x: pos.dx(),
                y: pos.dy(),
                buttons: $e.buttons as u32,
                contact: PointerContact {
                    pressure: $e.pressure,
                    pressure_min: $e.pressure_min,
                    pressure_max: $e.pressure_max,
                    distance: $e.distance,
                    distance_max: $e.distance_max,
                    radius_major: $e.radius_major,
                    radius_minor: $e.radius_minor,
                    orientation: $e.orientation,
                    tilt: $e.tilt,
                },
                samples: Vec::new(),
                timestamp_ns,
            }
        }};
    }

    let out = match event {
        WaftPointerEvent::Enter(e) => build!(PointerPhase::Enter, e),
        WaftPointerEvent::Exit(e) => build!(PointerPhase::Leave, e),
        WaftPointerEvent::Hover(e) => build!(PointerPhase::Move, e),
        WaftPointerEvent::Move(e) => build!(PointerPhase::Move, e),
        WaftPointerEvent::Down(e) => build!(PointerPhase::Down, e),
        WaftPointerEvent::Up(e) => build!(PointerPhase::Up, e),
        WaftPointerEvent::Cancel(e) => build!(PointerPhase::Cancel, e),
        _ => return None,
    };

    Some(out)
}

pub fn from_waft_key(data: KeyData) -> KeyEvent {
    let kind = match data.event_type {
        KeyEventType::Down => KeyKind::Down,
        KeyEventType::Up => KeyKind::Up,
        KeyEventType::Repeat => KeyKind::Repeat,
    };
    KeyEvent {
        timestamp_ns: data.time_stamp.as_nanos() as u64,
        kind,
        physical: data.physical,
        logical: data.logical,
        character: data.character,
        synthesized: data.synthesized,
    }
}

pub(crate) fn parse_cursor(name: &str) -> SystemMouseCursor {
    match name {
        "none" => SystemMouseCursors::NONE,
        "pointer" => SystemMouseCursors::CLICK,
        "text" => SystemMouseCursors::TEXT,
        "vertical-text" => SystemMouseCursors::VERTICAL_TEXT,
        "cell" => SystemMouseCursors::CELL,
        "crosshair" => SystemMouseCursors::PRECISE,
        "move" => SystemMouseCursors::MOVE,
        "grab" => SystemMouseCursors::GRAB,
        "grabbing" => SystemMouseCursors::GRABBING,
        "alias" => SystemMouseCursors::ALIAS,
        "copy" => SystemMouseCursors::COPY,
        "context-menu" => SystemMouseCursors::CONTEXT_MENU,
        "help" => SystemMouseCursors::HELP,
        "no-drop" => SystemMouseCursors::NO_DROP,
        "not-allowed" => SystemMouseCursors::FORBIDDEN,
        "wait" => SystemMouseCursors::WAIT,
        "progress" => SystemMouseCursors::PROGRESS,
        "all-scroll" => SystemMouseCursors::ALL_SCROLL,
        "ew-resize" => SystemMouseCursors::RESIZE_LEFT_RIGHT,
        "ns-resize" => SystemMouseCursors::RESIZE_UP_DOWN,
        "nwse-resize" => SystemMouseCursors::RESIZE_UP_LEFT_DOWN_RIGHT,
        "nesw-resize" => SystemMouseCursors::RESIZE_UP_RIGHT_DOWN_LEFT,
        "n-resize" => SystemMouseCursors::RESIZE_UP,
        "s-resize" => SystemMouseCursors::RESIZE_DOWN,
        "w-resize" => SystemMouseCursors::RESIZE_LEFT,
        "e-resize" => SystemMouseCursors::RESIZE_RIGHT,
        "nw-resize" => SystemMouseCursors::RESIZE_UP_LEFT,
        "ne-resize" => SystemMouseCursors::RESIZE_UP_RIGHT,
        "sw-resize" => SystemMouseCursors::RESIZE_DOWN_LEFT,
        "se-resize" => SystemMouseCursors::RESIZE_DOWN_RIGHT,
        "col-resize" => SystemMouseCursors::RESIZE_COLUMN,
        "row-resize" => SystemMouseCursors::RESIZE_ROW,
        "zoom-in" => SystemMouseCursors::ZOOM_IN,
        "zoom-out" => SystemMouseCursors::ZOOM_OUT,
        _ => SystemMouseCursors::BASIC,
    }
}

#[cfg(test)]
mod tests {
    use waft::{Offset, PointerDownEvent};

    use super::*;

    #[test]
    fn event_clock_aligns_foreign_epochs_while_preserving_deltas() {
        let clock = EventClock::new();
        // Android / iOS uptime (~10 hours) aligned onto a 2-second HostClock.
        let uptime_0 = Duration::from_secs(36_000);
        let t0 = clock.to_host_nanos(uptime_0, 2_000_000_000);
        assert_eq!(t0, 2_000_000_000);

        let t1 = clock.to_host_nanos(uptime_0 + Duration::from_millis(16), 2_050_000_000);
        assert_eq!(t1 - t0, 16_000_000);

        // Zero raw timestamps fall back to host_now_nanos without pinning the offset.
        let synthetic = clock.to_host_nanos(Duration::ZERO, 3_000_000_000);
        assert_eq!(synthetic, 3_000_000_000);
    }

    #[test]
    fn gesture_pointer_copies_contact_and_device_metadata() {
        let down = PointerDownEvent {
            kind: WaftPointerDeviceKind::Stylus,
            position: Offset::new(15.0, 25.0),
            buttons: 1,
            pressure: 0.75,
            pressure_min: 0.0,
            pressure_max: 1.0,
            tilt: 0.4,
            orientation: 1.2,
            radius_major: 3.0,
            radius_minor: 2.0,
            ..Default::default()
        };
        let ev = from_gesture_pointer(&WaftPointerEvent::Down(down), 7, 9).unwrap();
        assert_eq!(ev.phase, PointerPhase::Down);
        assert_eq!(ev.device_kind, PointerDeviceKind::Stylus);
        assert_eq!(ev.device_id, 7);
        assert_eq!(ev.pointer_id, 9);
        assert!((ev.contact.pressure - 0.75).abs() < f64::EPSILON);
        assert!((ev.contact.tilt - 0.4).abs() < f64::EPSILON);
        assert!((ev.contact.orientation - 1.2).abs() < f64::EPSILON);
    }
}
