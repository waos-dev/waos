//! `wasdk::views::PointerEvent` -> `waft_embedder::PointerReport` conversion.
//!
//! `wasdk::views` delivers logical view coordinates and per-event pan step deltas; Waft expects
//! physical pixels and cumulative pan totals for each active pan-zoom gesture.

use std::collections::HashMap;
use std::time::Duration;

use waft_embedder::{Contact, PointerDeviceKind, PointerReport, ReportedChange, ViewId};
use wasdk::views::{self, PointerEvent, PointerPhase};

#[derive(Default)]
pub(crate) struct PointerTracker {
    active_pans: HashMap<(u64, u32), [f64; 2]>,
    time_base: Option<u64>,
}

impl PointerTracker {
    /// Converts one `wasdk` pointer event into one or more Waft [`PointerReport`]s.
    ///
    /// Preserves exact inter-event timestamp deltas relative to the first pointer event (never
    /// clamping foreign host clock epochs to zero), and appends a `Remove` report after `Touch`
    /// `Up`/`Cancel` to match Waft's Android/iOS embedders.
    pub(crate) fn push_reports(
        &mut self,
        view_id: ViewId,
        event: &PointerEvent,
        scale: f64,
        out: &mut Vec<PointerReport>,
    ) {
        let dpr = if scale > 0.0 { scale } else { 1.0 };
        let key = (view_id.0, event.pointer_id);
        let buttons = i64::from(event.buttons);
        let kind = device_kind_of(event.device_kind);
        let position = [event.x * dpr, event.y * dpr];
        let time_stamp = self.pointer_timestamp(event.timestamp_ns);

        let mut remove_after = false;
        let change = match event.phase {
            PointerPhase::Enter => ReportedChange::Add,
            PointerPhase::Leave => {
                self.active_pans.remove(&key);
                ReportedChange::Remove
            }
            PointerPhase::Down => ReportedChange::Down { buttons },
            PointerPhase::Move => {
                if event.buttons != 0 || event.device_kind == views::PointerDeviceKind::Touch {
                    ReportedChange::Move { buttons }
                } else {
                    ReportedChange::Hover { buttons }
                }
            }
            PointerPhase::Up => {
                remove_after = kind == PointerDeviceKind::Touch;
                ReportedChange::Up { buttons }
            }
            PointerPhase::Cancel => {
                self.active_pans.remove(&key);
                remove_after = kind == PointerDeviceKind::Touch;
                ReportedChange::Cancel { buttons }
            }
            PointerPhase::Scroll => ReportedChange::Scroll {
                delta: [event.scroll_dx * dpr, event.scroll_dy * dpr],
            },
            PointerPhase::ScrollInertiaCancel => ReportedChange::ScrollInertiaCancel,
            PointerPhase::PanZoomStart => {
                self.active_pans.insert(key, [0.0, 0.0]);
                ReportedChange::PanZoomStart
            }
            PointerPhase::PanZoomUpdate => {
                let total = self.active_pans.entry(key).or_insert([0.0, 0.0]);
                total[0] += event.pan_dx * dpr;
                total[1] += event.pan_dy * dpr;
                ReportedChange::PanZoomUpdate {
                    pan: *total,
                    scale: event.scale,
                    rotation: event.rotation,
                }
            }
            PointerPhase::PanZoomEnd => {
                self.active_pans.remove(&key);
                ReportedChange::PanZoomEnd
            }
        };

        out.push(PointerReport {
            view_id,
            time_stamp,
            device: i64::from(event.pointer_id),
            kind,
            position,
            change,
            contact: Contact::default(),
        });

        if remove_after {
            out.push(PointerReport {
                view_id,
                time_stamp,
                device: i64::from(event.pointer_id),
                kind,
                position,
                change: ReportedChange::Remove,
                contact: Contact::default(),
            });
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
        self.active_pans.retain(|&(vid, _), _| vid != view_id.0);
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
