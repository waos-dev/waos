//! Pure conversions between Waft (`waft-embedder`, `waft-gestures`, `waft-services`) and
//! `waos-cap-views` types.

use waft::PointerEvent as WaftPointerEvent;
use waft_embedder::{
    KeyData, KeyEventType, PlatformRef, ViewPadding, WindowConfig as WaftWindowConfig,
};
use waft_services::{SystemMouseCursor, SystemMouseCursors};
use waos_cap_views::{
    Insets, KeyEvent, KeyKind, Point, PointerEvent, PointerPhase, Rect, ScreenId, ScreenInfo, Size,
    ViewMetrics, WindowConfig,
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

/// Translates a Waft widget-local [`WaftPointerEvent`] into a WaOS [`PointerEvent`].
///
/// Uses `local_position` (logical pixels relative to the guest canvas widget), so coordinates stay
/// accurate both in standalone windows and when composed inside a larger shell layout.
pub fn from_gesture_pointer(event: &WaftPointerEvent) -> Option<PointerEvent> {
    let (phase, pointer_id, pos, buttons, scroll_dx, scroll_dy, timestamp) = match event {
        WaftPointerEvent::Enter(e) => (
            PointerPhase::Enter,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Exit(e) => (
            PointerPhase::Leave,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Hover(e) => (
            PointerPhase::Move,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Move(e) => (
            PointerPhase::Move,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Down(e) => (
            PointerPhase::Down,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Up(e) => (
            PointerPhase::Up,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Cancel(e) => (
            PointerPhase::Cancel,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            0.0,
            0.0,
            e.time_stamp,
        ),
        WaftPointerEvent::Scroll(e) => (
            PointerPhase::Scroll,
            e.device as u32,
            e.local_position(),
            e.buttons as u32,
            e.scroll_delta.dx(),
            e.scroll_delta.dy(),
            e.time_stamp,
        ),
        _ => return None,
    };

    Some(PointerEvent {
        phase,
        pointer_id,
        x: pos.dx(),
        y: pos.dy(),
        buttons,
        scroll_dx,
        scroll_dy,
        timestamp_ns: timestamp.as_nanos() as u64,
    })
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
