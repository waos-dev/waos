//! Pointer, scroll, pinch, and cursor conversions between `wasdk:views@0.2.0` and `gpui`.
//!
//! Sign convention:
//! - `wasdk:views` `ScrollEvent` deltas (both `Lines` and `Pixels`, across `Wheel`, `Trackpad`,
//!   and `Momentum`) follow W3C WheelEvent / Flutter (`+dy` scrolls the viewport down / towards
//!   content end), whereas GPUI `ScrollDelta` follows macOS `NSEvent.scrollingDeltaY` (`+y` moves
//!   content down / viewport up), so all scroll deltas are negated here.

use gpui::{
    CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, PinchEvent as GpuiPinchEvent, Pixels, PlatformInput, Point,
    ScrollDelta as GpuiScrollDelta, ScrollEvent as GpuiScrollEvent,
    ScrollSource as GpuiScrollSource, TouchEvent, TouchId, TouchPhase, point, px,
};
use wasdk::views::{
    GesturePhase, PinchEvent, PointerContact, PointerDeviceKind, PointerEvent, PointerPhase,
    ScrollDelta, ScrollEvent, ScrollSource,
};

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

/// Per-window pointer state translating `wasdk:views` input events into GPUI `PlatformInput`.
pub(crate) struct PointerState {
    position: Point<Pixels>,
    buttons: u32,
    clicks: ClickTracker,
}

impl Default for PointerState {
    fn default() -> Self {
        Self {
            position: point(px(0.0), px(0.0)),
            buttons: 0,
            clicks: ClickTracker::default(),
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

    pub(crate) fn pointer(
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
        }
    }

    pub(crate) fn scroll(&mut self, ev: &ScrollEvent, modifiers: Modifiers) -> PlatformInput {
        let position = point(px(ev.x as f32), px(ev.y as f32));
        self.position = position;
        let delta = match ev.delta {
            ScrollDelta::Lines(d) => GpuiScrollDelta::Lines(point(-d.x as f32, -d.y as f32)),
            ScrollDelta::Pixels(d) => {
                GpuiScrollDelta::Pixels(point(px(-d.x as f32), px(-d.y as f32)))
            }
        };
        let touch_phase = match ev.source {
            ScrollSource::Wheel => TouchPhase::Moved,
            ScrollSource::Trackpad => gesture_to_touch_phase(ev.phase),
            ScrollSource::Momentum => match ev.phase {
                GesturePhase::Ended => TouchPhase::Ended,
                GesturePhase::Cancelled => TouchPhase::Cancelled,
                GesturePhase::None | GesturePhase::Started | GesturePhase::Moved => {
                    TouchPhase::Moved
                }
            },
        };
        PlatformInput::Scroll(GpuiScrollEvent {
            position,
            delta,
            modifiers,
            touch_phase,
            source: GpuiScrollSource::Pointer,
        })
    }

    pub(crate) fn pinch(&mut self, ev: &PinchEvent, modifiers: Modifiers) -> PlatformInput {
        let position = point(px(ev.x as f32), px(ev.y as f32));
        self.position = position;
        PlatformInput::Pinch(GpuiPinchEvent {
            position,
            delta: ev.delta as f32,
            modifiers,
            phase: gesture_to_touch_phase(ev.phase),
        })
    }

    pub(crate) fn scroll_inertia_cancel(&self, modifiers: Modifiers) -> PlatformInput {
        PlatformInput::Scroll(GpuiScrollEvent {
            position: self.position,
            delta: GpuiScrollDelta::Pixels(point(px(0.0), px(0.0))),
            modifiers,
            touch_phase: TouchPhase::Ended,
            source: GpuiScrollSource::Pointer,
        })
    }
}

fn gesture_to_touch_phase(phase: GesturePhase) -> TouchPhase {
    match phase {
        GesturePhase::Started => TouchPhase::Started,
        GesturePhase::None | GesturePhase::Moved => TouchPhase::Moved,
        GesturePhase::Ended => TouchPhase::Ended,
        GesturePhase::Cancelled => TouchPhase::Cancelled,
    }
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
        PointerPhase::Enter | PointerPhase::Leave => return None,
    };
    Some(TouchEvent {
        id: TouchId(u64::from(ev.pointer_id)),
        phase,
        position,
        predicted_position: None,
        force: normalized_force(&ev.contact),
    })
}

fn normalized_force(contact: &PointerContact) -> Option<f32> {
    let range = contact.pressure_max - contact.pressure_min;
    if range > 0.0 {
        Some(((contact.pressure - contact.pressure_min) / range).clamp(0.0, 1.0) as f32)
    } else {
        None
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
    use wasdk::views::Delta2d;

    use super::*;

    fn default_contact() -> PointerContact {
        PointerContact {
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
    fn scroll_events_negate_viewport_deltas_for_gpui_and_preserve_momentum_and_lines() {
        let mut state = PointerState::default();

        // Wheel line scroll: +3 lines down -> GPUI -3 lines.
        let wheel = ScrollEvent {
            x: 40.0,
            y: 50.0,
            delta: ScrollDelta::Lines(Delta2d { x: 0.0, y: 3.0 }),
            source: ScrollSource::Wheel,
            phase: GesturePhase::None,
            timestamp_ns: 1_000,
        };
        let PlatformInput::Scroll(scroll) = state.scroll(&wheel, Modifiers::none()) else {
            panic!("expected scroll");
        };
        let GpuiScrollDelta::Lines(lines) = scroll.delta else {
            panic!("expected line scroll delta");
        };
        assert_eq!(lines, point(0.0, -3.0));
        assert_eq!(scroll.touch_phase, TouchPhase::Moved);

        // Trackpad momentum tick: +24px viewport down -> GPUI -24px content up, TouchPhase::Moved.
        let momentum = ScrollEvent {
            x: 40.0,
            y: 50.0,
            delta: ScrollDelta::Pixels(Delta2d { x: 4.0, y: 24.0 }),
            source: ScrollSource::Momentum,
            phase: GesturePhase::Started,
            timestamp_ns: 2_000,
        };
        let PlatformInput::Scroll(scroll) = state.scroll(&momentum, Modifiers::none()) else {
            panic!("expected momentum scroll");
        };
        let GpuiScrollDelta::Pixels(pixels) = scroll.delta else {
            panic!("expected pixel scroll delta");
        };
        assert_eq!(pixels, point(px(-4.0), px(-24.0)));
        assert_eq!(scroll.touch_phase, TouchPhase::Moved);

        // Trackpad momentum end maps to TouchPhase::Ended.
        let momentum_end = ScrollEvent {
            phase: GesturePhase::Ended,
            delta: ScrollDelta::Pixels(Delta2d { x: 0.0, y: 0.0 }),
            ..momentum
        };
        let PlatformInput::Scroll(scroll) = state.scroll(&momentum_end, Modifiers::none()) else {
            panic!("expected momentum end");
        };
        assert_eq!(scroll.touch_phase, TouchPhase::Ended);
    }

    #[test]
    fn pinch_and_touch_force_translate_directly() {
        let mut state = PointerState::default();

        let pinch = PinchEvent {
            x: 100.0,
            y: 120.0,
            delta: 0.25,
            phase: GesturePhase::Moved,
            timestamp_ns: 1_000,
        };
        let PlatformInput::Pinch(ev) = state.pinch(&pinch, Modifiers::none()) else {
            panic!("expected pinch");
        };
        assert!((ev.delta - 0.25).abs() < 1e-5);
        assert_eq!(ev.phase, TouchPhase::Moved);

        let touch = PointerEvent {
            phase: PointerPhase::Down,
            device_kind: PointerDeviceKind::Touch,
            device_id: 0,
            pointer_id: 7,
            x: 10.0,
            y: 20.0,
            buttons: 1,
            contact: PointerContact {
                pressure: 2.0,
                pressure_min: 0.0,
                pressure_max: 4.0,
                ..default_contact()
            },
            samples: Vec::new(),
            timestamp_ns: 2_000,
        };
        let Some(PlatformInput::Touch(t)) = state.pointer(&touch, Modifiers::none()) else {
            panic!("expected touch");
        };
        assert_eq!(t.id, TouchId(7));
        assert_eq!(t.force, Some(0.5));
    }

    #[test]
    fn mouse_up_reports_the_released_button_for_right_middle_and_chords() {
        let mut state = PointerState::default();
        let make_mouse = |phase, buttons| PointerEvent {
            phase,
            device_kind: PointerDeviceKind::Mouse,
            device_id: 0,
            pointer_id: 0,
            x: 10.0,
            y: 20.0,
            buttons,
            contact: default_contact(),
            samples: Vec::new(),
            timestamp_ns: 1_000,
        };

        // Right-button down and up.
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Down, 2), Modifiers::none()),
            Some(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                ..
            }))
        ));
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Up, 0), Modifiers::none()),
            Some(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                ..
            }))
        ));

        // Middle-button down and up.
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Down, 4), Modifiers::none()),
            Some(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Middle,
                ..
            }))
        ));
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Up, 0), Modifiers::none()),
            Some(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Middle,
                ..
            }))
        ));

        // Chord: left held (1), right pressed (3), right released (1), left released (0).
        state.pointer(&make_mouse(PointerPhase::Down, 1), Modifiers::none());
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Down, 3), Modifiers::none()),
            Some(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                ..
            }))
        ));
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Up, 1), Modifiers::none()),
            Some(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                ..
            }))
        ));
        assert!(matches!(
            state.pointer(&make_mouse(PointerPhase::Up, 0), Modifiers::none()),
            Some(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                ..
            }))
        ));
    }
}
