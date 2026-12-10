//! Pointer and cursor conversions between `wasdk:views` and `gpui`.

use gpui::{
    CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase,
    point, px,
};
use wasdk::views::PointerEvent;

pub(crate) fn cursor_name(style: CursorStyle) -> &'static str {
    match style {
        CursorStyle::PointingHand => "pointer",
        CursorStyle::IBeam | CursorStyle::IBeamCursorForVerticalLayout => "text",
        CursorStyle::Crosshair => "crosshair",
        CursorStyle::OpenHand => "grab",
        CursorStyle::ClosedHand => "grabbing",
        CursorStyle::OperationNotAllowed => "not-allowed",
        CursorStyle::ResizeLeftRight | CursorStyle::ResizeColumn => "ew-resize",
        CursorStyle::ResizeUpDown | CursorStyle::ResizeRow => "ns-resize",
        _ => "default",
    }
}

pub(crate) fn pointer_to_input(
    ev: &PointerEvent,
    modifiers: Modifiers,
    last_position: &mut Point<Pixels>,
    last_buttons: &mut u32,
) -> Option<PlatformInput> {
    let position = point(px(ev.x as f32), px(ev.y as f32));
    *last_position = position;

    match ev.phase.as_str() {
        "down" => {
            let changed = ev.buttons & !*last_buttons;
            *last_buttons = ev.buttons;
            Some(PlatformInput::MouseDown(MouseDownEvent {
                button: button_from_mask(if changed != 0 { changed } else { ev.buttons }),
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }))
        }
        "up" => {
            let changed = *last_buttons & !ev.buttons;
            *last_buttons = ev.buttons;
            Some(PlatformInput::MouseUp(MouseUpEvent {
                button: button_from_mask(if changed != 0 { changed } else { 1 }),
                position,
                modifiers,
                click_count: 1,
            }))
        }
        "move" | "enter" => {
            *last_buttons = ev.buttons;
            Some(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: (ev.buttons != 0).then(|| button_from_mask(ev.buttons)),
                modifiers,
            }))
        }
        "leave" | "cancel" => {
            *last_buttons = 0;
            Some(PlatformInput::MouseExited(MouseExitEvent {
                position,
                pressed_button: None,
                modifiers,
            }))
        }
        "scroll" => Some(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(ev.scroll_dx as f32), px(ev.scroll_dy as f32))),
            modifiers,
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        })),
        _ => None,
    }
}

fn button_from_mask(mask: u32) -> MouseButton {
    if (mask & 2) != 0 {
        MouseButton::Right
    } else if (mask & 4) != 0 {
        MouseButton::Middle
    } else {
        MouseButton::Left
    }
}
