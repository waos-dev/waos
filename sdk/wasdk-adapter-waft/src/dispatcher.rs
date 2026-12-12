//! `waft_embedder::Dispatcher` and timer alarm over `wasdk::sleep` + `futures::channel::mpsc`.

use std::future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use waft_embedder::Dispatcher;
use web_time::Instant;

use crate::event_loop::Event;

/// Bridge from Waft's `Dispatcher` into the guest event loop.
pub(crate) struct Wake {
    tx: UnboundedSender<Event>,
    wake_pending: AtomicBool,
    timer_wakeup: Mutex<Option<Instant>>,
}

impl Wake {
    pub(crate) fn new(tx: UnboundedSender<Event>) -> Self {
        Self {
            tx,
            wake_pending: AtomicBool::new(false),
            timer_wakeup: Mutex::new(None),
        }
    }

    pub(crate) fn clear_wake_pending(&self) {
        self.wake_pending.store(false, Ordering::SeqCst);
    }

    pub(crate) fn timer_wakeup(&self) -> Option<Instant> {
        *self.timer_wakeup.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn clear_timer_wakeup(&self) {
        *self.timer_wakeup.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

impl Dispatcher for Wake {
    fn wake_at(&self, timer_wakeup: Option<Instant>) {
        *self.timer_wakeup.lock().unwrap_or_else(|p| p.into_inner()) = timer_wakeup;
        let _ = self.tx.unbounded_send(Event::TimerChanged);
    }

    fn wake_now(&self) {
        if !self.wake_pending.swap(true, Ordering::SeqCst) {
            let _ = self.tx.unbounded_send(Event::WakeNow);
        }
    }

    fn dispatch(&self, work: Box<dyn FnOnce() + Send>) {
        let tx = self.tx.clone();
        wasdk::spawn(async move {
            work();
            let _ = tx.unbounded_send(Event::WakeNow);
        });
    }
}

/// Sleeps until the currently scheduled timer deadline (or pends forever when `None`).
pub(crate) async fn wait_until(deadline: Option<Instant>) {
    let Some(target) = deadline else {
        return future::pending().await;
    };
    let now = Instant::now();
    if target <= now {
        return;
    }
    let remaining = target.checked_duration_since(now).unwrap_or(Duration::ZERO);
    wasdk::sleep(remaining).await;
}
