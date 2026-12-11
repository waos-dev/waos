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

const DOUBLE_CLICK_INTERVAL_NS: u64 = 500_000_000;
const DOUBLE_CLICK_RADIUS_PX: f32 = 5.0;

/// Tracks rapid consecutive clicks on the same mouse button within the double-click time and
/// distance thresholds so GPUI receives accurate `click_count` values (word/line selection).
#[derive(Default)]
pub(crate) struct ClickTracker {
    last_button: Option<MouseButton>,
    last_position: Point<Pixels>,
    last_down_ns: u64,
    count: usize,
}

impl ClickTracker {
    fn on_down(
        &mut self,
        button: MouseButton,
        position: Point<Pixels>,
        timestamp_ns: u64,
    ) -> usize {
        let same_button = self.last_button == Some(button);
        let within_time = timestamp_ns > 0
            && timestamp_ns.saturating_sub(self.last_down_ns) <= DOUBLE_CLICK_INTERVAL_NS;
        let dx = f32::from(position.x) - f32::from(self.last_position.x);
        let dy = f32::from(position.y) - f32::from(self.last_position.y);
        let within_distance = dx * dx + dy * dy <= DOUBLE_CLICK_RADIUS_PX * DOUBLE_CLICK_RADIUS_PX;

        if same_button && within_time && within_distance {
            self.count += 1;
        } else {
            self.count = 1;
        }
        self.last_button = Some(button);
        self.last_position = position;
        self.last_down_ns = timestamp_ns;
        self.count
    }

    fn on_up(&self, button: MouseButton) -> usize {
        if self.last_button == Some(button) {
            self.count.max(1)
        } else {
            1
        }
    }

    pub(crate) fn reset(&mut self) {
        self.last_button = None;
        self.count = 0;
    }
}

pub(crate) fn pointer_to_input(
    ev: &PointerEvent,
    modifiers: Modifiers,
    last_position: &mut Point<Pixels>,
    last_buttons: &mut u32,
    clicks: &mut ClickTracker,
) -> Option<PlatformInput> {
    let position = point(px(ev.x as f32), px(ev.y as f32));
    *last_position = position;

    match ev.phase.as_str() {
        "down" => {
            let changed = ev.buttons & !*last_buttons;
            *last_buttons = ev.buttons;
            let button = button_from_mask(if changed != 0 { changed } else { ev.buttons });
            let click_count = clicks.on_down(button, position, ev.timestamp_ns);
            Some(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            }))
        }
        "up" => {
            let changed = *last_buttons & !ev.buttons;
            *last_buttons = ev.buttons;
            let button = button_from_mask(if changed != 0 { changed } else { 1 });
            let click_count = clicks.on_up(button);
            Some(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count,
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
            clicks.reset();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_tracker_counts_double_and_triple_clicks_and_resets_on_timeout_or_move() {
        let mut tracker = ClickTracker::default();
        let origin = point(px(100.0), px(200.0));

        assert_eq!(tracker.on_down(MouseButton::Left, origin, 1_000_000_000), 1);
        assert_eq!(tracker.on_up(MouseButton::Left), 1);
        assert_eq!(
            tracker.on_down(
                MouseButton::Left,
                point(px(102.0), px(201.0)),
                1_200_000_000
            ),
            2
        );
        assert_eq!(tracker.on_up(MouseButton::Left), 2);
        assert_eq!(tracker.on_down(MouseButton::Left, origin, 1_450_000_000), 3);

        // Moving past the radius resets count to 1.
        assert_eq!(
            tracker.on_down(
                MouseButton::Left,
                point(px(120.0), px(200.0)),
                1_600_000_000
            ),
            1
        );
        // Exceeding the double-click interval resets count to 1.
        assert_eq!(
            tracker.on_down(
                MouseButton::Left,
                point(px(120.0), px(200.0)),
                2_500_000_000
            ),
            1
        );
        // Switching buttons resets count to 1.
        assert_eq!(
            tracker.on_down(
                MouseButton::Right,
                point(px(120.0), px(200.0)),
                2_600_000_000
            ),
            1
        );
    }
}
