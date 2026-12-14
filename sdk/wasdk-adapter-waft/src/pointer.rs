//! `wasdk:views@0.2.0` pointer/scroll/pinch/rotate -> `waft_embedder::PointerReport` conversion.
//!
//! `wasdk:views` delivers logical view coordinates, viewport-direction scroll deltas (`+dy` down),
//! and per-event pinch/rotate step deltas; Waft expects physical pixels and cumulative totals for
//! each active trackpad pan-zoom gesture. Native OS `ScrollSource::Momentum` is intentionally
//! ignored here because Waft's own `Scrollable` simulates ballistic fling from `PanZoomEnd`.

use std::collections::HashMap;
use std::time::Duration;

use waft_embedder::{Contact, PointerDeviceKind, PointerReport, ReportedChange, ViewId};
use wasdk::views::{
    self, GesturePhase, PinchEvent, PointerContact, PointerEvent, PointerPhase, RotateEvent,
    ScrollDelta, ScrollEvent, ScrollSource,
};

const LINE_SCROLL_LOGICAL_PX: f64 = 40.0;
/// Synthetic Waft device IDs above the `u32` `pointer_id` range so wheel and trackpad gesture
/// streams never collide with active pointer/touch IDs.
const TRACKPAD_DEVICE_ID: i64 = (u32::MAX as i64) + 1;
const WHEEL_DEVICE_ID: i64 = (u32::MAX as i64) + 2;

#[derive(Clone, Copy, Debug)]
struct ActivePanZoom {
    pan: [f64; 2],
    scale: f64,
    rotation: f64,
    scroll: bool,
    pinch: bool,
    rotate: bool,
}

impl Default for ActivePanZoom {
    fn default() -> Self {
        Self {
            pan: [0.0, 0.0],
            scale: 1.0,
            rotation: 0.0,
            scroll: false,
            pinch: false,
            rotate: false,
        }
    }
}

impl ActivePanZoom {
    fn any_active(&self) -> bool {
        self.scroll || self.pinch || self.rotate
    }
}

#[derive(Default)]
pub(crate) struct PointerTracker {
    active_pan_zoom: HashMap<u64, ActivePanZoom>,
    last_pointer: HashMap<u64, ([f64; 2], i64, Duration)>,
    time_base: Option<u64>,
}

impl PointerTracker {
    /// Converts one `wasdk` pointer event into one or more Waft [`PointerReport`]s.
    ///
    /// Preserves exact inter-event timestamp deltas relative to the first event, copies full
    /// [`PointerContact`] metadata, replays any coalesced `samples`, and appends a `Remove`
    /// report after `Touch` `Up`/`Cancel` to match Waft's Android/iOS embedders.
    pub(crate) fn push_pointer_reports(
        &mut self,
        view_id: ViewId,
        event: &PointerEvent,
        scale: f64,
        out: &mut Vec<PointerReport>,
    ) {
        let dpr = positive_scale(scale);
        let buttons = i64::from(event.buttons);
        let kind = device_kind_of(event.device_kind);
        let device = i64::from(event.pointer_id);

        if event.phase == PointerPhase::Move && !event.samples.is_empty() {
            let sample_change = move_or_hover(event.device_kind, buttons);
            let base_contact = contact_of(&event.contact);
            for sample in &event.samples {
                out.push(PointerReport {
                    view_id,
                    time_stamp: self.pointer_timestamp(sample.timestamp_ns),
                    device,
                    kind,
                    position: [sample.x * dpr, sample.y * dpr],
                    change: sample_change,
                    contact: Contact {
                        pressure: sample.pressure,
                        ..base_contact
                    },
                });
            }
        }

        let position = [event.x * dpr, event.y * dpr];
        let time_stamp = self.pointer_timestamp(event.timestamp_ns);
        self.last_pointer
            .insert(view_id.0, (position, device, time_stamp));

        let mut remove_after = false;
        let change = match event.phase {
            PointerPhase::Enter => ReportedChange::Add,
            PointerPhase::Leave => ReportedChange::Remove,
            PointerPhase::Down => ReportedChange::Down { buttons },
            PointerPhase::Move => move_or_hover(event.device_kind, buttons),
            PointerPhase::Up => {
                remove_after = kind == PointerDeviceKind::Touch;
                ReportedChange::Up { buttons }
            }
            PointerPhase::Cancel => {
                remove_after = kind == PointerDeviceKind::Touch;
                ReportedChange::Cancel { buttons }
            }
        };

        out.push(PointerReport {
            view_id,
            time_stamp,
            device,
            kind,
            position,
            change,
            contact: contact_of(&event.contact),
        });

        if remove_after {
            out.push(PointerReport {
                view_id,
                time_stamp,
                device,
                kind,
                position,
                change: ReportedChange::Remove,
                contact: Contact::default(),
            });
        }
    }

    pub(crate) fn push_scroll_reports(
        &mut self,
        view_id: ViewId,
        event: &ScrollEvent,
        scale: f64,
        out: &mut Vec<PointerReport>,
    ) {
        let dpr = positive_scale(scale);
        let position = [event.x * dpr, event.y * dpr];
        let time_stamp = self.pointer_timestamp(event.timestamp_ns);
        let delta = scroll_delta_physical(event.delta, dpr);

        match event.source {
            ScrollSource::Wheel => {
                self.last_pointer
                    .insert(view_id.0, (position, WHEEL_DEVICE_ID, time_stamp));
                out.push(PointerReport {
                    view_id,
                    time_stamp,
                    device: WHEEL_DEVICE_ID,
                    kind: PointerDeviceKind::Mouse,
                    position,
                    change: ReportedChange::Scroll { delta },
                    contact: Contact::default(),
                });
            }
            ScrollSource::Trackpad => {
                self.last_pointer
                    .insert(view_id.0, (position, TRACKPAD_DEVICE_ID, time_stamp));
                // Waft pan-zoom tracks finger movement (opposite sign to viewport scroll delta).
                self.apply_pan_zoom(
                    view_id,
                    position,
                    time_stamp,
                    event.phase,
                    |st, active| {
                        st.scroll = active;
                        st.pan[0] -= delta[0];
                        st.pan[1] -= delta[1];
                    },
                    out,
                );
            }
            ScrollSource::Momentum => {
                // Waft guest `Scrollable` generates its own ballistic fling from `PanZoomEnd`
                // velocity and cancels it on `ScrollInertiaCancel`. Ignoring native OS momentum
                // avoids double-scrolling.
            }
        }
    }

    pub(crate) fn push_pinch_reports(
        &mut self,
        view_id: ViewId,
        event: &PinchEvent,
        scale: f64,
        out: &mut Vec<PointerReport>,
    ) {
        let dpr = positive_scale(scale);
        let position = [event.x * dpr, event.y * dpr];
        let time_stamp = self.pointer_timestamp(event.timestamp_ns);
        self.last_pointer
            .insert(view_id.0, (position, TRACKPAD_DEVICE_ID, time_stamp));

        if event.phase == GesturePhase::None {
            out.push(PointerReport {
                view_id,
                time_stamp,
                device: WHEEL_DEVICE_ID,
                kind: PointerDeviceKind::Mouse,
                position,
                change: ReportedChange::Scale {
                    scale: (1.0 + event.delta).max(0.01),
                },
                contact: Contact::default(),
            });
            return;
        }

        self.apply_pan_zoom(
            view_id,
            position,
            time_stamp,
            event.phase,
            |st, active| {
                st.pinch = active;
                st.scale = (st.scale * (1.0 + event.delta)).max(0.01);
            },
            out,
        );
    }

    pub(crate) fn push_rotate_reports(
        &mut self,
        view_id: ViewId,
        event: &RotateEvent,
        scale: f64,
        out: &mut Vec<PointerReport>,
    ) {
        let dpr = positive_scale(scale);
        let position = [event.x * dpr, event.y * dpr];
        let time_stamp = self.pointer_timestamp(event.timestamp_ns);
        self.last_pointer
            .insert(view_id.0, (position, TRACKPAD_DEVICE_ID, time_stamp));

        if event.phase == GesturePhase::None {
            return;
        }

        self.apply_pan_zoom(
            view_id,
            position,
            time_stamp,
            event.phase,
            |st, active| {
                st.rotate = active;
                st.rotation += event.delta;
            },
            out,
        );
    }

    pub(crate) fn push_scroll_inertia_cancel(
        &mut self,
        view_id: ViewId,
        out: &mut Vec<PointerReport>,
    ) {
        let (position, device, time_stamp) = self
            .last_pointer
            .get(&view_id.0)
            .copied()
            .unwrap_or(([0.0, 0.0], TRACKPAD_DEVICE_ID, Duration::ZERO));
        out.push(PointerReport {
            view_id,
            time_stamp,
            device,
            kind: PointerDeviceKind::Trackpad,
            position,
            change: ReportedChange::ScrollInertiaCancel,
            contact: Contact::default(),
        });
    }

    fn apply_pan_zoom(
        &mut self,
        view_id: ViewId,
        position: [f64; 2],
        time_stamp: Duration,
        phase: GesturePhase,
        update: impl FnOnce(&mut ActivePanZoom, bool),
        out: &mut Vec<PointerReport>,
    ) {
        let key = view_id.0;
        let ending = matches!(phase, GesturePhase::Ended | GesturePhase::Cancelled);

        if ending {
            let Some(mut state) = self.active_pan_zoom.remove(&key) else {
                return;
            };
            update(&mut state, false);
            if state.any_active() {
                self.active_pan_zoom.insert(key, state);
            } else {
                out.push(trackpad_report(
                    view_id,
                    time_stamp,
                    TRACKPAD_DEVICE_ID,
                    position,
                    ReportedChange::PanZoomEnd,
                ));
            }
            return;
        }

        let started_now = !self.active_pan_zoom.contains_key(&key);
        let state = self.active_pan_zoom.entry(key).or_default();
        if started_now {
            out.push(trackpad_report(
                view_id,
                time_stamp,
                TRACKPAD_DEVICE_ID,
                position,
                ReportedChange::PanZoomStart,
            ));
        }
        update(state, true);
        if phase == GesturePhase::Moved || !started_now {
            out.push(trackpad_report(
                view_id,
                time_stamp,
                TRACKPAD_DEVICE_ID,
                position,
                ReportedChange::PanZoomUpdate {
                    pan: state.pan,
                    scale: state.scale,
                    rotation: state.rotation,
                },
            ));
        }
    }

    fn pointer_timestamp(&mut self, timestamp_ns: u64) -> Duration {
        let base = *self.time_base.get_or_insert(timestamp_ns);
        if timestamp_ns < base {
            self.time_base = Some(timestamp_ns);
            Duration::ZERO
        } else {
            Duration::from_nanos(timestamp_ns - base)
        }
    }

    pub(crate) fn remove_view(&mut self, view_id: ViewId) {
        self.active_pan_zoom.remove(&view_id.0);
        self.last_pointer.remove(&view_id.0);
    }
}

fn positive_scale(scale: f64) -> f64 {
    if scale > 0.0 { scale } else { 1.0 }
}

fn move_or_hover(kind: views::PointerDeviceKind, buttons: i64) -> ReportedChange {
    if buttons != 0 || kind == views::PointerDeviceKind::Touch {
        ReportedChange::Move { buttons }
    } else {
        ReportedChange::Hover { buttons }
    }
}

fn scroll_delta_physical(delta: ScrollDelta, dpr: f64) -> [f64; 2] {
    match delta {
        ScrollDelta::Pixels(d) => [d.x * dpr, d.y * dpr],
        ScrollDelta::Lines(d) => [
            d.x * LINE_SCROLL_LOGICAL_PX * dpr,
            d.y * LINE_SCROLL_LOGICAL_PX * dpr,
        ],
    }
}

fn trackpad_report(
    view_id: ViewId,
    time_stamp: Duration,
    device: i64,
    position: [f64; 2],
    change: ReportedChange,
) -> PointerReport {
    PointerReport {
        view_id,
        time_stamp,
        device,
        kind: PointerDeviceKind::Trackpad,
        position,
        change,
        contact: Contact::default(),
    }
}

fn contact_of(contact: &PointerContact) -> Contact {
    Contact {
        pressure: contact.pressure,
        pressure_min: contact.pressure_min,
        pressure_max: contact.pressure_max,
        distance: contact.distance,
        distance_max: contact.distance_max,
        radius_major: contact.radius_major,
        radius_minor: contact.radius_minor,
        orientation: contact.orientation,
        tilt: contact.tilt,
        ..Contact::default()
    }
}

fn device_kind_of(kind: views::PointerDeviceKind) -> PointerDeviceKind {
    match kind {
        views::PointerDeviceKind::Mouse => PointerDeviceKind::Mouse,
        views::PointerDeviceKind::Touch => PointerDeviceKind::Touch,
        views::PointerDeviceKind::Stylus => PointerDeviceKind::Stylus,
        views::PointerDeviceKind::InvertedStylus => PointerDeviceKind::InvertedStylus,
        views::PointerDeviceKind::Trackpad => PointerDeviceKind::Trackpad,
        views::PointerDeviceKind::Unknown => PointerDeviceKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use wasdk::views::{Delta2d, PointerSample};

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
    fn pointer_copies_contact_and_replays_coalesced_samples() {
        let mut tracker = PointerTracker::default();
        let mut out = Vec::new();
        let view = ViewId(1);

        let ev = PointerEvent {
            phase: PointerPhase::Move,
            device_kind: views::PointerDeviceKind::Stylus,
            device_id: 5,
            pointer_id: 5,
            x: 20.0,
            y: 30.0,
            buttons: 1,
            contact: PointerContact {
                pressure: 0.8,
                tilt: 0.5,
                ..default_contact()
            },
            samples: vec![PointerSample {
                x: 15.0,
                y: 25.0,
                pressure: 0.4,
                timestamp_ns: 1_000,
            }],
            timestamp_ns: 2_000,
        };

        tracker.push_pointer_reports(view, &ev, 2.0, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].position, [30.0, 50.0]);
        assert_eq!(out[0].contact.pressure, 0.4);
        assert_eq!(out[1].position, [40.0, 60.0]);
        assert_eq!(out[1].contact.pressure, 0.8);
        assert_eq!(out[1].contact.tilt, 0.5);
    }

    #[test]
    fn trackpad_scroll_accumulates_pan_zoom_and_ignores_native_momentum() {
        let mut tracker = PointerTracker::default();
        let mut out = Vec::new();
        let view = ViewId(1);

        tracker.push_scroll_reports(
            view,
            &ScrollEvent {
                x: 50.0,
                y: 60.0,
                delta: ScrollDelta::Pixels(Delta2d { x: 0.0, y: 0.0 }),
                source: ScrollSource::Trackpad,
                phase: GesturePhase::Started,
                timestamp_ns: 1_000,
            },
            2.0,
            &mut out,
        );
        tracker.push_scroll_reports(
            view,
            &ScrollEvent {
                x: 50.0,
                y: 60.0,
                delta: ScrollDelta::Pixels(Delta2d { x: 0.0, y: 10.0 }),
                source: ScrollSource::Trackpad,
                phase: GesturePhase::Moved,
                timestamp_ns: 2_000,
            },
            2.0,
            &mut out,
        );
        tracker.push_scroll_reports(
            view,
            &ScrollEvent {
                x: 50.0,
                y: 60.0,
                delta: ScrollDelta::Pixels(Delta2d { x: 0.0, y: 0.0 }),
                source: ScrollSource::Trackpad,
                phase: GesturePhase::Ended,
                timestamp_ns: 3_000,
            },
            2.0,
            &mut out,
        );
        // Native OS momentum is ignored because Waft simulates its own fling.
        tracker.push_scroll_reports(
            view,
            &ScrollEvent {
                x: 50.0,
                y: 60.0,
                delta: ScrollDelta::Pixels(Delta2d { x: 0.0, y: 5.0 }),
                source: ScrollSource::Momentum,
                phase: GesturePhase::Moved,
                timestamp_ns: 4_000,
            },
            2.0,
            &mut out,
        );

        assert_eq!(out.len(), 3);
        assert_eq!(out[0].change, ReportedChange::PanZoomStart);
        assert_eq!(
            out[1].change,
            ReportedChange::PanZoomUpdate {
                pan: [0.0, -20.0],
                scale: 1.0,
                rotation: 0.0,
            }
        );
        assert_eq!(out[2].change, ReportedChange::PanZoomEnd);
    }

    #[test]
    fn scroll_inertia_cancel_reuses_last_pointer_position() {
        let mut tracker = PointerTracker::default();
        let mut out = Vec::new();
        let view = ViewId(1);

        tracker.push_scroll_reports(
            view,
            &ScrollEvent {
                x: 40.0,
                y: 80.0,
                delta: ScrollDelta::Pixels(Delta2d { x: 0.0, y: 12.0 }),
                source: ScrollSource::Wheel,
                phase: GesturePhase::None,
                timestamp_ns: 1_000,
            },
            2.0,
            &mut out,
        );
        out.clear();

        tracker.push_scroll_inertia_cancel(view, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].position, [80.0, 160.0]);
        assert_eq!(out[0].change, ReportedChange::ScrollInertiaCancel);
    }
}
