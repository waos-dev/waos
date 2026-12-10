//! Type conversions between `waos-cap-views` domain types and `wasdk:views` WIT types.

use waos_cap_views::{
    Insets, KeyEvent, KeyKind, Point, PointerEvent, PointerPhase, Rect, Size, ViewError, ViewEvent,
    ViewMetrics,
};

use crate::bindings::wasdk::views::{views, windows};

pub fn from_wit_point(p: windows::Point) -> Point {
    Point { x: p.x, y: p.y }
}

pub fn to_wit_point(p: Point) -> windows::Point {
    windows::Point { x: p.x, y: p.y }
}

pub fn from_wit_size(s: windows::Size) -> Size {
    Size {
        width: s.width,
        height: s.height,
    }
}

pub fn to_wit_size(s: Size) -> windows::Size {
    windows::Size {
        width: s.width,
        height: s.height,
    }
}

pub fn from_wit_rect(r: windows::Rect) -> Rect {
    Rect {
        origin: from_wit_point(r.origin),
        size: from_wit_size(r.size),
    }
}

pub fn to_wit_rect(r: Rect) -> windows::Rect {
    windows::Rect {
        origin: to_wit_point(r.origin),
        size: to_wit_size(r.size),
    }
}

pub fn default_wit_rect() -> windows::Rect {
    windows::Rect {
        origin: windows::Point { x: 0.0, y: 0.0 },
        size: windows::Size {
            width: 0.0,
            height: 0.0,
        },
    }
}

pub fn to_wit_insets(i: Insets) -> views::Insets {
    views::Insets {
        top: i.top,
        right: i.right,
        bottom: i.bottom,
        left: i.left,
    }
}

pub fn to_wit_metrics(m: ViewMetrics) -> views::Metrics {
    views::Metrics {
        width: m.width,
        height: m.height,
        scale: m.scale,
        padding: to_wit_insets(m.padding),
        view_insets: to_wit_insets(m.view_insets),
    }
}

pub fn default_wit_metrics() -> views::Metrics {
    to_wit_metrics(ViewMetrics::default())
}

pub fn to_wit_error(err: ViewError) -> views::ViewError {
    match err {
        ViewError::Unsupported => views::ViewError::Unsupported,
        ViewError::Revoked => views::ViewError::Revoked,
        ViewError::Closed => views::ViewError::Failed("view is closed".to_owned()),
        ViewError::Failed(msg) => views::ViewError::Failed(msg),
    }
}

fn to_wit_pointer(p: PointerEvent) -> views::PointerEvent {
    let phase = match p.phase {
        PointerPhase::Down => "down",
        PointerPhase::Move => "move",
        PointerPhase::Up => "up",
        PointerPhase::Cancel => "cancel",
        PointerPhase::Enter => "enter",
        PointerPhase::Leave => "leave",
        PointerPhase::Scroll => "scroll",
    };
    views::PointerEvent {
        phase: phase.to_owned(),
        pointer_id: p.pointer_id,
        x: p.x,
        y: p.y,
        buttons: p.buttons,
        scroll_dx: p.scroll_dx,
        scroll_dy: p.scroll_dy,
        timestamp_ns: p.timestamp_ns,
    }
}

fn to_wit_key(k: KeyEvent) -> views::KeyEvent {
    let kind = match k.kind {
        KeyKind::Down => views::KeyKind::Down,
        KeyKind::Up => views::KeyKind::Up,
        KeyKind::Repeat => views::KeyKind::Repeat,
    };
    views::KeyEvent {
        timestamp_ns: k.timestamp_ns,
        kind,
        physical: k.physical,
        logical: k.logical,
        character: k.character,
        synthesized: k.synthesized,
    }
}

pub fn to_wit_event(ev: ViewEvent) -> views::ViewEvent {
    match ev {
        ViewEvent::Frame { timestamp_ns } => views::ViewEvent::Frame(timestamp_ns),
        ViewEvent::Metrics(m) => views::ViewEvent::Metrics(to_wit_metrics(m)),
        ViewEvent::Pointer(p) => views::ViewEvent::Pointer(to_wit_pointer(p)),
        ViewEvent::Key(k) => views::ViewEvent::Key(to_wit_key(k)),
        ViewEvent::Focus(focused) => views::ViewEvent::Focus(focused),
        ViewEvent::CloseRequested => views::ViewEvent::CloseRequested,
        ViewEvent::WindowChanged => views::ViewEvent::WindowChanged,
    }
}
