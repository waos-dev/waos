//! Single-threaded GPUI `PlatformDispatcher` over cooperative Wasm tasks.

use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::{BinaryHeap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use gpui::{PlatformDispatcher, Priority, RunnableVariant};

use crate::event_loop::Notice;

pub(crate) struct WasdkDispatcher {
    queues: Mutex<Queues>,
    wake_sent: AtomicBool,
    notices: mpsc::UnboundedSender<Notice>,
}

#[derive(Default)]
struct Queues {
    main: VecDeque<RunnableVariant>,
    background: BinaryHeap<QueuedRunnable>,
    timers: BinaryHeap<Reverse<Timer>>,
    sequence: u64,
}

struct QueuedRunnable {
    rank: u8,
    sequence: u64,
    runnable: RunnableVariant,
}

struct Timer {
    deadline: Instant,
    sequence: u64,
    runnable: RunnableVariant,
}

impl WasdkDispatcher {
    pub(crate) fn new(notices: mpsc::UnboundedSender<Notice>) -> Self {
        Self {
            queues: Mutex::new(Queues::default()),
            wake_sent: AtomicBool::new(false),
            notices,
        }
    }

    pub(crate) fn next_work(&self, now: Instant) -> Option<RunnableVariant> {
        let mut queues = self.lock();
        if queues
            .timers
            .peek()
            .is_some_and(|Reverse(timer)| timer.deadline <= now)
        {
            return queues.timers.pop().map(|Reverse(timer)| timer.runnable);
        }
        if let Some(runnable) = queues.main.pop_front() {
            return Some(runnable);
        }
        queues.background.pop().map(|queued| queued.runnable)
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.lock()
            .timers
            .peek()
            .map(|Reverse(timer)| timer.deadline)
    }

    pub(crate) fn has_runnable_work(&self, now: Instant) -> bool {
        let queues = self.lock();
        !queues.main.is_empty()
            || !queues.background.is_empty()
            || queues
                .timers
                .peek()
                .is_some_and(|Reverse(timer)| timer.deadline <= now)
    }

    pub(crate) fn take_wake(&self) {
        self.wake_sent.store(false, Ordering::Relaxed);
    }

    fn push(&self, place: impl FnOnce(&mut Queues, u64)) {
        {
            let mut queues = self.lock();
            let sequence = queues.sequence;
            queues.sequence += 1;
            place(&mut queues, sequence);
        }
        if !self.wake_sent.swap(true, Ordering::Relaxed) {
            let _ = self.notices.unbounded_send(Notice::Wake);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl PlatformDispatcher for WasdkDispatcher {
    fn is_main_thread(&self) -> bool {
        true
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        self.push(|queues, sequence| {
            queues.background.push(QueuedRunnable {
                rank: rank(priority),
                sequence,
                runnable,
            })
        });
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, _priority: Priority) {
        self.push(|queues, _| queues.main.push_back(runnable));
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        let deadline = Instant::now() + duration;
        self.push(|queues, sequence| {
            queues.timers.push(Reverse(Timer {
                deadline,
                sequence,
                runnable,
            }))
        });
    }

    fn spawn_realtime(&self, function: Box<dyn FnOnce() + Send>) {
        let _ = self.notices.unbounded_send(Notice::Realtime(function));
    }
}

fn rank(priority: Priority) -> u8 {
    match priority {
        Priority::RealtimeAudio => 4,
        Priority::High => 3,
        Priority::Medium => 2,
        Priority::Low => 1,
    }
}

impl PartialEq for QueuedRunnable {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == CmpOrdering::Equal
    }
}
impl Eq for QueuedRunnable {}
impl PartialOrd for QueuedRunnable {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for QueuedRunnable {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.rank
            .cmp(&other.rank)
            .then(other.sequence.cmp(&self.sequence))
    }
}

impl PartialEq for Timer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == CmpOrdering::Equal
    }
}
impl Eq for Timer {}
impl PartialOrd for Timer {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for Timer {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.deadline
            .cmp(&other.deadline)
            .then(self.sequence.cmp(&other.sequence))
    }
}
