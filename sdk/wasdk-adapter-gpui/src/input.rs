//! Pointer and cursor conversions between `wasdk:views` and `gpui`.
//!
//! Sign conventions:
//! - `wasdk:views` `Scroll` follows Flutter / W3C WheelEvent (`+dy` scrolls the viewport down),
//!   whereas GPUI `ScrollDelta::Pixels` follows macOS `NSEvent.scrollingDeltaY` (`+y` moves
//!   content down / viewport up), so wheel scroll deltas are negated here.
//! - `wasdk:views` `PanZoomUpdate` carries step deltas along finger/content movement, matching
//!   GPUI's `ScrollDelta::Pixels` sign directly (not negated).

use gpui::{
    CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, PinchEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent,
    ScrollSource, TouchEvent, TouchId, TouchPhase, point, px,
};
use wasdk::views::{PointerDeviceKind, PointerEvent, PointerPhase};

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
struct ClickTracker {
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

    fn reset(&mut self) {
        self.last_button = None;
        self.count = 0;
    }
}

/// Per-window pointer state translating `wasdk:views` pointer events into GPUI `PlatformInput`.
pub(crate) struct PointerState {
    position: Point<Pixels>,
    buttons: u32,
    clicks: ClickTracker,
    pan_zoom_scale: f64,
    pan_zoom_pinching: bool,
}

impl Default for PointerState {
    fn default() -> Self {
        Self {
            position: point(px(0.0), px(0.0)),
            buttons: 0,
            clicks: ClickTracker::default(),
            pan_zoom_scale: 1.0,
            pan_zoom_pinching: false,
        }
    }
}

impl PointerState {
    pub(crate) fn position(&self) -> Point<Pixels> {
        self.position
    }

    pub(crate) fn reset_clicks(&mut self) {
        self.clicks.reset();
    }

    pub(crate) fn input(
        &mut self,
        ev: &PointerEvent,
        modifiers: Modifiers,
    ) -> Option<PlatformInput> {
        let position = point(px(ev.x as f32), px(ev.y as f32));
        self.position = position;

        if is_touch_device(ev.device_kind) {
            return touch_event(ev, position).map(PlatformInput::Touch);
        }

        match ev.phase {
            PointerPhase::Down => {
                let changed = ev.buttons & !self.buttons;
                self.buttons = ev.buttons;
                let button = button_from_mask(if changed != 0 { changed } else { ev.buttons });
                let click_count = self.clicks.on_down(button, position, ev.timestamp_ns);
                Some(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }))
            }
            PointerPhase::Up => {
                let changed = self.buttons & !ev.buttons;
                self.buttons = ev.buttons;
                let button = button_from_mask(if changed != 0 { changed } else { 1 });
                let click_count = self.clicks.on_up(button);
                Some(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                }))
            }
            PointerPhase::Move | PointerPhase::Enter => {
                self.buttons = ev.buttons;
                Some(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: (ev.buttons != 0).then(|| button_from_mask(ev.buttons)),
                    modifiers,
                }))
            }
            PointerPhase::Leave | PointerPhase::Cancel => {
                self.buttons = 0;
                self.clicks.reset();
                Some(PlatformInput::MouseExited(MouseExitEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }))
            }
            PointerPhase::Scroll => Some(scroll_event(
                position,
                point(px(-ev.scroll_dx as f32), px(-ev.scroll_dy as f32)),
                modifiers,
                TouchPhase::Moved,
            )),
            PointerPhase::ScrollInertiaCancel => Some(scroll_event(
                position,
                point(px(0.0), px(0.0)),
                modifiers,
                TouchPhase::Ended,
            )),
            PointerPhase::PanZoomStart => {
                self.pan_zoom_scale = 1.0;
                self.pan_zoom_pinching = false;
                Some(scroll_event(
                    position,
                    point(px(0.0), px(0.0)),
                    modifiers,
                    TouchPhase::Started,
                ))
            }
            PointerPhase::PanZoomUpdate => Some(self.pan_zoom_update(ev, position, modifiers)),
            PointerPhase::PanZoomEnd => {
                if std::mem::take(&mut self.pan_zoom_pinching) {
                    Some(PlatformInput::Pinch(PinchEvent {
                        position,
                        delta: 0.0,
                        modifiers,
                        phase: TouchPhase::Ended,
                    }))
                } else {
                    Some(scroll_event(
                        position,
                        point(px(0.0), px(0.0)),
                        modifiers,
                        TouchPhase::Ended,
                    ))
                }
            }
        }
    }

    fn pan_zoom_update(
        &mut self,
        ev: &PointerEvent,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) -> PlatformInput {
        let prev_scale = std::mem::replace(&mut self.pan_zoom_scale, ev.scale);
        if (ev.scale - prev_scale).abs() > f64::EPSILON {
            let phase = if std::mem::replace(&mut self.pan_zoom_pinching, true) {
                TouchPhase::Moved
            } else {
                TouchPhase::Started
            };
            return PlatformInput::Pinch(PinchEvent {
                position,
                delta: (ev.scale / prev_scale.max(f64::EPSILON) - 1.0) as f32,
                modifiers,
                phase,
            });
        }
        scroll_event(
            position,
            point(px(ev.pan_dx as f32), px(ev.pan_dy as f32)),
            modifiers,
            TouchPhase::Moved,
        )
    }
}

fn scroll_event(
    position: Point<Pixels>,
    delta: Point<Pixels>,
    modifiers: Modifiers,
    touch_phase: TouchPhase,
) -> PlatformInput {
    PlatformInput::Scroll(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(delta),
        modifiers,
        touch_phase,
        source: ScrollSource::Pointer,
    })
}

fn is_touch_device(kind: PointerDeviceKind) -> bool {
    matches!(
        kind,
        PointerDeviceKind::Touch | PointerDeviceKind::Stylus | PointerDeviceKind::InvertedStylus
    )
}

fn touch_event(ev: &PointerEvent, position: Point<Pixels>) -> Option<TouchEvent> {
    let phase = match ev.phase {
        PointerPhase::Down => TouchPhase::Started,
        PointerPhase::Move => TouchPhase::Moved,
        PointerPhase::Up => TouchPhase::Ended,
        PointerPhase::Cancel => TouchPhase::Cancelled,
        _ => return None,
    };
    Some(TouchEvent {
        id: TouchId(u64::from(ev.pointer_id)),
        phase,
        position,
        predicted_position: None,
        force: None,
    })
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

    fn sample_event(phase: PointerPhase, device_kind: PointerDeviceKind) -> PointerEvent {
        PointerEvent {
            phase,
            device_kind,
            pointer_id: 0,
            x: 40.0,
            y: 50.0,
            buttons: 0,
            scroll_dx: 0.0,
            scroll_dy: 0.0,
            pan_dx: 0.0,
            pan_dy: 0.0,
            scale: 1.0,
            rotation: 0.0,
            timestamp_ns: 1_000_000,
        }
    }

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

    #[test]
    fn mouse_wheel_scroll_negates_viewport_delta_for_gpui_content_convention() {
        let mut state = PointerState::default();
        let mut ev = sample_event(PointerPhase::Scroll, PointerDeviceKind::Mouse);
        ev.scroll_dx = 12.0;
        ev.scroll_dy = 40.0; // viewport scrolls down -> content moves up (-40)

        let Some(PlatformInput::Scroll(scroll)) = state.input(&ev, Modifiers::none()) else {
            panic!("expected scroll input");
        };
        let ScrollDelta::Pixels(delta) = scroll.delta else {
            panic!("expected pixel scroll delta");
        };
        assert_eq!(delta, point(px(-12.0), px(-40.0)));
    }

    #[test]
    fn trackpad_pan_zoom_keeps_content_sign_and_emits_pinch_on_scale_change() {
        let mut state = PointerState::default();

        let start = sample_event(PointerPhase::PanZoomStart, PointerDeviceKind::Trackpad);
        let Some(PlatformInput::Scroll(s)) = state.input(&start, Modifiers::none()) else {
            panic!("expected scroll started");
        };
        assert_eq!(s.touch_phase, TouchPhase::Started);

        let mut pan = sample_event(PointerPhase::PanZoomUpdate, PointerDeviceKind::Trackpad);
        pan.pan_dx = 5.0;
        pan.pan_dy = -18.0; // fingers move up -> content moves up (-18)
        let Some(PlatformInput::Scroll(p)) = state.input(&pan, Modifiers::none()) else {
            panic!("expected scroll moved");
        };
        let ScrollDelta::Pixels(delta) = p.delta else {
            panic!("expected pixel delta");
        };
        assert_eq!(delta, point(px(5.0), px(-18.0)));
        assert_eq!(p.touch_phase, TouchPhase::Moved);

        let mut pinch = sample_event(PointerPhase::PanZoomUpdate, PointerDeviceKind::Trackpad);
        pinch.scale = 1.25;
        let Some(PlatformInput::Pinch(pinch_ev)) = state.input(&pinch, Modifiers::none()) else {
            panic!("expected pinch event");
        };
        assert!((pinch_ev.delta - 0.25).abs() < 1e-5);
        assert_eq!(pinch_ev.phase, TouchPhase::Started);

        let end = sample_event(PointerPhase::PanZoomEnd, PointerDeviceKind::Trackpad);
        let Some(PlatformInput::Pinch(end_ev)) = state.input(&end, Modifiers::none()) else {
            panic!("expected pinch ended");
        };
        assert_eq!(end_ev.phase, TouchPhase::Ended);
    }
}
