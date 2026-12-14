//! Domain-owned view event queue separating ordered input history from the frame pacing slot.
//!
//! Invariants:
//! - **Ordering barriers preserved**: `Metrics` stays in FIFO order relative to input so resize /
//!   DPI changes never jump ahead of pre-resize pointer coordinates, while consecutive `Metrics` at
//!   the tail coalesce to the latest geometry.
//! - **Lossless continuous input**: pressed drags, touches, stylus strokes, pan/zoom deltas, keys,
//!   focus, IME, and close events are delivered losslessly in order. Only consecutive unpressed
//!   mouse hovers (`Mouse` + `Move` + `buttons == 0`) at the tail coalesce.
//! - **Finite, at-most-one `Frame` delivery**: when a `Frame` is queued, it records a barrier at
//!   the current tail of `ordered`, so input queued *before* vsync arrives before `Frame`, while
//!   new input arriving *after* vsync cannot starve `Frame`.
//! - **Explicit teardown & safety backstop**: [`ViewEventSender::close`] explicitly ends the
//!   stream on logical view removal regardless of lingering clones. Reaching [`MAX_QUEUED_EVENTS`]
//!   closes the queue cleanly rather than silently dropping discrete transitions.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use futures::Stream;

use crate::{PointerDeviceKind, PointerPhase, ViewEvent};

/// Hard memory safety backstop for a completely wedged guest; exceeding it closes the stream
/// rather than silently dropping mid-sequence state transitions.
pub const MAX_QUEUED_EVENTS: usize = 8192;

/// Returned by [`ViewEventSender::send`] once the queue is closed (explicitly, by receiver drop,
/// or after hitting [`MAX_QUEUED_EVENTS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueClosed;

struct PendingFrame {
    timestamp_ns: u64,
    /// Number of events in `ordered` that arrived before this frame and must drain ahead of it.
    events_ahead: usize,
}

struct QueueInner {
    max_events: usize,
    ordered: VecDeque<ViewEvent>,
    pending_frame: Option<PendingFrame>,
    closed: bool,
    sender_count: usize,
    waker: Option<Waker>,
}

struct SharedQueue {
    inner: Mutex<QueueInner>,
}

impl SharedQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, QueueInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Host-side sender pushing events into a view's [`ViewEventReceiver`].
pub struct ViewEventSender {
    shared: Arc<SharedQueue>,
}

impl Clone for ViewEventSender {
    fn clone(&self) -> Self {
        self.shared.lock().sender_count += 1;
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for ViewEventSender {
    fn drop(&mut self) {
        let waker = {
            let mut inner = self.shared.lock();
            inner.sender_count = inner.sender_count.saturating_sub(1);
            if inner.sender_count == 0 {
                inner.closed = true;
                inner.waker.take()
            } else {
                None
            }
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl ViewEventSender {
    /// Enqueues `event`. Returns `Err(QueueClosed)` once the queue has been closed (explicitly, by
    /// receiver drop, or by hitting the memory backstop).
    pub fn send(&self, event: ViewEvent) -> Result<(), QueueClosed> {
        let waker = {
            let mut inner = self.shared.lock();
            if inner.closed {
                return Err(QueueClosed);
            }
            match event {
                ViewEvent::Frame { timestamp_ns } => match &mut inner.pending_frame {
                    Some(existing) => {
                        // Keep the earlier `events_ahead` barrier so repeated vsync updates
                        // never push frame delivery further behind newer input.
                        existing.timestamp_ns = timestamp_ns;
                    }
                    None => {
                        inner.pending_frame = Some(PendingFrame {
                            timestamp_ns,
                            events_ahead: inner.ordered.len(),
                        });
                    }
                },
                other => {
                    if let Some(uncoalesced) = try_coalesce_tail(&mut inner.ordered, other) {
                        if inner.ordered.len() >= inner.max_events {
                            inner.closed = true;
                            let waker = inner.waker.take();
                            drop(inner);
                            if let Some(w) = waker {
                                w.wake();
                            }
                            return Err(QueueClosed);
                        }
                        inner.ordered.push_back(uncoalesced);
                    }
                }
            }
            inner.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
        Ok(())
    }

    /// Explicitly closes the queue on logical view teardown, guaranteeing the guest receives EOF
    /// even if other sender clones still exist transiently.
    pub fn close(&self) {
        let waker = {
            let mut inner = self.shared.lock();
            inner.closed = true;
            inner.pending_frame = None;
            inner.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// Returns `true` if a `ViewEvent::Frame` is currently queued and awaiting consumption.
    pub fn has_pending_frame(&self) -> bool {
        self.shared.lock().pending_frame.is_some()
    }

    /// Returns the number of currently queued ordered input/state events.
    pub fn queued_len(&self) -> usize {
        self.shared.lock().ordered.len()
    }
}

/// Guest-side stream draining [`ViewEvent`]s while enforcing ordering barriers and at-most-one
/// finite `Frame` delivery.
pub struct ViewEventReceiver {
    shared: Arc<SharedQueue>,
}

impl Drop for ViewEventReceiver {
    fn drop(&mut self) {
        let mut inner = self.shared.lock();
        inner.closed = true;
        inner.ordered.clear();
        inner.pending_frame = None;
        inner.waker = None;
    }
}

impl ViewEventReceiver {
    /// Non-blocking pop for tests and synchronous drains.
    pub fn try_recv(&mut self) -> Option<ViewEvent> {
        pop_next_locked(&mut self.shared.lock())
    }
}

impl Stream for ViewEventReceiver {
    type Item = ViewEvent;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut inner = self.shared.lock();
        if let Some(ev) = pop_next_locked(&mut inner) {
            Poll::Ready(Some(ev))
        } else if inner.closed {
            Poll::Ready(None)
        } else {
            inner.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn pop_next_locked(inner: &mut QueueInner) -> Option<ViewEvent> {
    if let Some(frame) = &inner.pending_frame
        && frame.events_ahead == 0
    {
        let frame = inner.pending_frame.take().unwrap();
        return Some(ViewEvent::Frame {
            timestamp_ns: frame.timestamp_ns,
        });
    }
    if let Some(event) = inner.ordered.pop_front() {
        if let Some(frame) = &mut inner.pending_frame {
            frame.events_ahead = frame.events_ahead.saturating_sub(1);
        }
        return Some(event);
    }
    inner.pending_frame.take().map(|frame| ViewEvent::Frame {
        timestamp_ns: frame.timestamp_ns,
    })
}

/// Coalesces replaceable tail events without disturbing ordering barriers:
/// - consecutive `Metrics` updates replace the tail in place;
/// - consecutive unpressed `Mouse` hover moves (`buttons == 0 && samples.is_empty()`) replace the
///   tail in place.
///
/// Returns `None` if coalesced, or `Some(incoming)` if the event must be pushed.
fn try_coalesce_tail(ordered: &mut VecDeque<ViewEvent>, incoming: ViewEvent) -> Option<ViewEvent> {
    let Some(tail) = ordered.back_mut() else {
        return Some(incoming);
    };
    match (tail, incoming) {
        (ViewEvent::Metrics(prev), ViewEvent::Metrics(next)) => {
            *prev = next;
            None
        }
        (ViewEvent::Pointer(prev), ViewEvent::Pointer(next))
            if prev.device_kind == PointerDeviceKind::Mouse
                && next.device_kind == PointerDeviceKind::Mouse
                && prev.phase == PointerPhase::Move
                && next.phase == PointerPhase::Move
                && prev.buttons == 0
                && next.buttons == 0
                && prev.pointer_id == next.pointer_id
                && prev.samples.is_empty()
                && next.samples.is_empty() =>
        {
            *prev = next;
            None
        }
        (_, other) => Some(other),
    }
}

/// Creates a [`ViewEventSender`] / [`ViewEventReceiver`] pair with the default safety backstop.
pub fn view_event_channel() -> (ViewEventSender, ViewEventReceiver) {
    view_event_channel_with_capacity(MAX_QUEUED_EVENTS)
}

fn view_event_channel_with_capacity(max_events: usize) -> (ViewEventSender, ViewEventReceiver) {
    let shared = Arc::new(SharedQueue {
        inner: Mutex::new(QueueInner {
            max_events: max_events.max(16),
            ordered: VecDeque::new(),
            pending_frame: None,
            closed: false,
            sender_count: 1,
            waker: None,
        }),
    });
    (
        ViewEventSender {
            shared: Arc::clone(&shared),
        },
        ViewEventReceiver { shared },
    )
}

#[cfg(test)]
mod tests {
    use crate::{PointerEvent, ViewMetrics};

    use super::*;

    fn pointer_move(kind: PointerDeviceKind, buttons: u32, x: f64) -> ViewEvent {
        ViewEvent::Pointer(PointerEvent {
            phase: PointerPhase::Move,
            device_kind: kind,
            device_id: 0,
            pointer_id: 1,
            x,
            y: 0.0,
            buttons,
            contact: crate::PointerContact::default(),
            samples: Vec::new(),
            timestamp_ns: 0,
        })
    }

    #[test]
    fn preserves_metrics_order_and_delivers_frame_at_finite_barrier() {
        let (tx, mut rx) = view_event_channel();

        // Pre-resize touch drag, then two consecutive Metrics (coalesce at tail), then Frame,
        // then post-vsync touch drag (must NOT starve the Frame).
        tx.send(pointer_move(PointerDeviceKind::Touch, 1, 1.0))
            .unwrap();
        tx.send(ViewEvent::Metrics(ViewMetrics {
            width: 100,
            ..Default::default()
        }))
        .unwrap();
        tx.send(ViewEvent::Metrics(ViewMetrics {
            width: 200,
            ..Default::default()
        }))
        .unwrap();
        tx.send(ViewEvent::Frame { timestamp_ns: 100 }).unwrap();
        tx.send(ViewEvent::Frame { timestamp_ns: 200 }).unwrap();
        tx.send(pointer_move(PointerDeviceKind::Touch, 1, 2.0))
            .unwrap();

        assert!(tx.has_pending_frame());
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if (p.x - 1.0).abs() < f64::EPSILON
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Metrics(m)) if m.width == 200
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Frame { timestamp_ns: 200 })
        ));
        assert!(!tx.has_pending_frame());
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if (p.x - 2.0).abs() < f64::EPSILON
        ));
        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn coalesces_unpressed_mouse_hover_but_preserves_drags_and_touches() {
        let (tx, mut rx) = view_event_channel();
        tx.send(pointer_move(PointerDeviceKind::Mouse, 0, 10.0))
            .unwrap();
        tx.send(pointer_move(PointerDeviceKind::Mouse, 0, 20.0))
            .unwrap();
        tx.send(pointer_move(PointerDeviceKind::Mouse, 1, 30.0))
            .unwrap();
        tx.send(pointer_move(PointerDeviceKind::Mouse, 1, 40.0))
            .unwrap();

        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.buttons == 0 && (p.x - 20.0).abs() < f64::EPSILON
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.buttons == 1 && (p.x - 30.0).abs() < f64::EPSILON
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.buttons == 1 && (p.x - 40.0).abs() < f64::EPSILON
        ));
        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn explicit_close_ends_stream_even_with_cloned_senders() {
        let (tx, mut rx) = view_event_channel();
        let _leaked_clone = tx.clone();
        tx.send(ViewEvent::CloseRequested).unwrap();
        tx.close();
        assert!(tx.send(ViewEvent::Focus(true)).is_err());
        assert!(matches!(rx.try_recv(), Some(ViewEvent::CloseRequested)));
        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn hard_backstop_closes_queue_instead_of_silently_dropping_events() {
        let (tx, _rx) = view_event_channel_with_capacity(16);
        for i in 0..16 {
            tx.send(pointer_move(PointerDeviceKind::Touch, 1, i as f64))
                .unwrap();
        }
        assert!(tx.send(ViewEvent::CloseRequested).is_err());
        assert!(tx.send(ViewEvent::Focus(false)).is_err());
    }
}
