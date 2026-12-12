//! Type conversions between `waos-cap-views` domain types and `wasdk:views` WIT types.

use waos_cap_views::{
    Insets, KeyEvent, KeyKind, NumberFormat, PixelRect, Point, PointerDeviceKind, PointerEvent,
    PointerPhase, Rect, Size, TextAffinity, TextCapitalization, TextEditingValue, TextInputAction,
    TextInputConfiguration, TextInputType, TextRange, TextSelection, ViewError, ViewEvent,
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
        PointerPhase::Down => views::PointerPhase::Down,
        PointerPhase::Move => views::PointerPhase::Move,
        PointerPhase::Up => views::PointerPhase::Up,
        PointerPhase::Cancel => views::PointerPhase::Cancel,
        PointerPhase::Enter => views::PointerPhase::Enter,
        PointerPhase::Leave => views::PointerPhase::Leave,
        PointerPhase::Scroll => views::PointerPhase::Scroll,
        PointerPhase::ScrollInertiaCancel => views::PointerPhase::ScrollInertiaCancel,
        PointerPhase::PanZoomStart => views::PointerPhase::PanZoomStart,
        PointerPhase::PanZoomUpdate => views::PointerPhase::PanZoomUpdate,
        PointerPhase::PanZoomEnd => views::PointerPhase::PanZoomEnd,
    };
    let device_kind = match p.device_kind {
        PointerDeviceKind::Mouse => views::PointerDeviceKind::Mouse,
        PointerDeviceKind::Touch => views::PointerDeviceKind::Touch,
        PointerDeviceKind::Stylus => views::PointerDeviceKind::Stylus,
        PointerDeviceKind::InvertedStylus => views::PointerDeviceKind::InvertedStylus,
        PointerDeviceKind::Trackpad => views::PointerDeviceKind::Trackpad,
        PointerDeviceKind::Unknown => views::PointerDeviceKind::Unknown,
    };
    views::PointerEvent {
        phase,
        device_kind,
        pointer_id: p.pointer_id,
        x: p.x,
        y: p.y,
        buttons: p.buttons,
        scroll_dx: p.scroll_dx,
        scroll_dy: p.scroll_dy,
        pan_dx: p.pan_dx,
        pan_dy: p.pan_dy,
        scale: p.scale,
        rotation: p.rotation,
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

pub fn from_wit_pixel_rect(r: views::PixelRect) -> PixelRect {
    PixelRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

pub fn from_wit_text_input_config(c: views::TextInputConfiguration) -> TextInputConfiguration {
    TextInputConfiguration {
        input_type: match c.input_type {
            views::TextInputType::Text => TextInputType::Text,
            views::TextInputType::Multiline => TextInputType::Multiline,
            views::TextInputType::Number(n) => TextInputType::Number(NumberFormat {
                signed: n.signed,
                decimal: n.decimal,
            }),
            views::TextInputType::Phone => TextInputType::Phone,
            views::TextInputType::Datetime => TextInputType::Datetime,
            views::TextInputType::EmailAddress => TextInputType::EmailAddress,
            views::TextInputType::Url => TextInputType::Url,
            views::TextInputType::VisiblePassword => TextInputType::VisiblePassword,
            views::TextInputType::Name => TextInputType::Name,
            views::TextInputType::StreetAddress => TextInputType::StreetAddress,
            views::TextInputType::None => TextInputType::None,
            views::TextInputType::WebSearch => TextInputType::WebSearch,
            views::TextInputType::Twitter => TextInputType::Twitter,
        },
        input_action: from_wit_text_input_action(c.input_action),
        obscure_text: c.obscure_text,
        autocorrect: c.autocorrect,
        enable_suggestions: c.enable_suggestions,
        text_capitalization: match c.text_capitalization {
            views::TextCapitalization::Words => TextCapitalization::Words,
            views::TextCapitalization::Sentences => TextCapitalization::Sentences,
            views::TextCapitalization::Characters => TextCapitalization::Characters,
            views::TextCapitalization::None => TextCapitalization::None,
        },
        read_only: c.read_only,
    }
}

pub fn from_wit_editing_value(v: views::TextEditingValue) -> TextEditingValue {
    TextEditingValue {
        text: v.text,
        selection: v.selection.map(|s| TextSelection {
            base_offset: s.base_offset,
            extent_offset: s.extent_offset,
            affinity: match s.affinity {
                views::TextAffinity::Upstream => TextAffinity::Upstream,
                views::TextAffinity::Downstream => TextAffinity::Downstream,
            },
            is_directional: s.is_directional,
        }),
        composing: v.composing.map(|r| TextRange {
            start: r.start,
            end: r.end,
        }),
    }
}

fn to_wit_editing_value(v: TextEditingValue) -> views::TextEditingValue {
    views::TextEditingValue {
        text: v.text,
        selection: v.selection.map(|s| views::TextSelection {
            base_offset: s.base_offset,
            extent_offset: s.extent_offset,
            affinity: match s.affinity {
                TextAffinity::Upstream => views::TextAffinity::Upstream,
                TextAffinity::Downstream => views::TextAffinity::Downstream,
            },
            is_directional: s.is_directional,
        }),
        composing: v.composing.map(|r| views::TextRange {
            start: r.start,
            end: r.end,
        }),
    }
}

fn from_wit_text_input_action(a: views::TextInputAction) -> TextInputAction {
    match a {
        views::TextInputAction::None => TextInputAction::None,
        views::TextInputAction::Unspecified => TextInputAction::Unspecified,
        views::TextInputAction::Done => TextInputAction::Done,
        views::TextInputAction::Go => TextInputAction::Go,
        views::TextInputAction::Search => TextInputAction::Search,
        views::TextInputAction::Send => TextInputAction::Send,
        views::TextInputAction::Next => TextInputAction::Next,
        views::TextInputAction::Previous => TextInputAction::Previous,
        views::TextInputAction::ContinueAction => TextInputAction::ContinueAction,
        views::TextInputAction::Join => TextInputAction::Join,
        views::TextInputAction::Route => TextInputAction::Route,
        views::TextInputAction::EmergencyCall => TextInputAction::EmergencyCall,
        views::TextInputAction::Newline => TextInputAction::Newline,
    }
}

fn to_wit_text_input_action(a: TextInputAction) -> views::TextInputAction {
    match a {
        TextInputAction::None => views::TextInputAction::None,
        TextInputAction::Unspecified => views::TextInputAction::Unspecified,
        TextInputAction::Done => views::TextInputAction::Done,
        TextInputAction::Go => views::TextInputAction::Go,
        TextInputAction::Search => views::TextInputAction::Search,
        TextInputAction::Send => views::TextInputAction::Send,
        TextInputAction::Next => views::TextInputAction::Next,
        TextInputAction::Previous => views::TextInputAction::Previous,
        TextInputAction::ContinueAction => views::TextInputAction::ContinueAction,
        TextInputAction::Join => views::TextInputAction::Join,
        TextInputAction::Route => views::TextInputAction::Route,
        TextInputAction::EmergencyCall => views::TextInputAction::EmergencyCall,
        TextInputAction::Newline => views::TextInputAction::Newline,
    }
}

pub fn to_wit_event(
    ev: ViewEvent,
    make_reply: impl FnOnce(
        waos_cap_views::KeyReply,
    )
        -> wasmtime::Result<wasmtime::component::Resource<crate::KeyReplyObject>>,
) -> wasmtime::Result<views::ViewEvent> {
    Ok(match ev {
        ViewEvent::Frame { timestamp_ns } => views::ViewEvent::Frame(timestamp_ns),
        ViewEvent::Metrics(m) => views::ViewEvent::Metrics(to_wit_metrics(m)),
        ViewEvent::Pointer(p) => views::ViewEvent::Pointer(to_wit_pointer(p)),
        ViewEvent::Key(k) => views::ViewEvent::Key(views::KeyInput {
            event: to_wit_key(k.event),
            reply: make_reply(k.reply)?,
        }),
        ViewEvent::Focus(focused) => views::ViewEvent::Focus(focused),
        ViewEvent::TextInputEditingValue(v) => {
            views::ViewEvent::TextInputEditingValue(to_wit_editing_value(v))
        }
        ViewEvent::TextInputAction(a) => {
            views::ViewEvent::TextInputAction(to_wit_text_input_action(a))
        }
        ViewEvent::TextInputClosed => views::ViewEvent::TextInputClosed,
        ViewEvent::CloseRequested => views::ViewEvent::CloseRequested,
        ViewEvent::PopRoute => views::ViewEvent::PopRoute,
        ViewEvent::WindowChanged => views::ViewEvent::WindowChanged,
    })
}
