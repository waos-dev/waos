//! Pure conversions between `waft-embedder` and `waos-cap-views` types.

use waft_embedder::{
    KeyData, KeyEventType, PlatformRef, PointerReport, ReportedChange, SystemMouseCursorKind,
    ViewPadding, WindowConfig as WaftWindowConfig,
};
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

pub(crate) fn from_waft_pointer(report: PointerReport, scale: f64) -> Option<PointerEvent> {
    let (phase, buttons, scroll_dx, scroll_dy) = match report.change {
        ReportedChange::Add => (PointerPhase::Enter, 0, 0.0, 0.0),
        ReportedChange::Remove => (PointerPhase::Leave, 0, 0.0, 0.0),
        ReportedChange::Hover { buttons } | ReportedChange::Move { buttons } => {
            (PointerPhase::Move, buttons as u32, 0.0, 0.0)
        }
        ReportedChange::Down { buttons } => (PointerPhase::Down, buttons as u32, 0.0, 0.0),
        ReportedChange::Up { buttons } => (PointerPhase::Up, buttons as u32, 0.0, 0.0),
        ReportedChange::Cancel { buttons } => (PointerPhase::Cancel, buttons as u32, 0.0, 0.0),
        ReportedChange::Scroll { delta } => {
            (PointerPhase::Scroll, 0, delta[0] / scale, delta[1] / scale)
        }
        _ => return None,
    };

    Some(PointerEvent {
        phase,
        pointer_id: report.device as u32,
        x: report.position[0] / scale,
        y: report.position[1] / scale,
        buttons,
        scroll_dx,
        scroll_dy,
        timestamp_ns: report.time_stamp.as_nanos() as u64,
    })
}

pub(crate) fn from_waft_key(data: KeyData) -> KeyEvent {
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

pub(crate) fn parse_cursor(name: &str) -> SystemMouseCursorKind {
    match name {
        "none" => SystemMouseCursorKind::None,
        "pointer" => SystemMouseCursorKind::Click,
        "text" => SystemMouseCursorKind::Text,
        "crosshair" => SystemMouseCursorKind::Precise,
        "move" => SystemMouseCursorKind::Move,
        "grab" => SystemMouseCursorKind::Grab,
        "grabbing" => SystemMouseCursorKind::Grabbing,
        "not-allowed" => SystemMouseCursorKind::Forbidden,
        "wait" => SystemMouseCursorKind::Wait,
        "progress" => SystemMouseCursorKind::Progress,
        "ew-resize" => SystemMouseCursorKind::ResizeLeftRight,
        "ns-resize" => SystemMouseCursorKind::ResizeUpDown,
        _ => SystemMouseCursorKind::Basic,
    }
}
