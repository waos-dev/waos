//! `wasdk::views::PointerEvent` -> `waft_embedder::PointerReport` conversion.
//!
//! `wasdk::views` delivers logical view coordinates and per-event pan step deltas; Waft expects
//! physical pixels and cumulative pan totals for each active pan-zoom gesture.

use std::collections::HashMap;

use waft_embedder::{Contact, PointerDeviceKind, PointerReport, ReportedChange, ViewId};
use wasdk::views::{self, PointerEvent, PointerPhase};

use crate::system::elapsed_of;

#[derive(Default)]
pub(crate) struct PointerTracker {
    active_pans: HashMap<(u64, u32), [f64; 2]>,
}

impl PointerTracker {
    pub(crate) fn convert(
        &mut self,
        view_id: ViewId,
        event: &PointerEvent,
        scale: f64,
    ) -> PointerReport {
        let dpr = if scale > 0.0 { scale } else { 1.0 };
        let key = (view_id.0, event.pointer_id);
        let buttons = i64::from(event.buttons);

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
            PointerPhase::Up => ReportedChange::Up { buttons },
            PointerPhase::Cancel => {
                self.active_pans.remove(&key);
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

        PointerReport {
            view_id,
            time_stamp: elapsed_of(event.timestamp_ns),
            device: i64::from(event.pointer_id),
            kind: device_kind_of(event.device_kind),
            position: [event.x * dpr, event.y * dpr],
            change,
            contact: Contact::default(),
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
