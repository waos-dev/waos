//! GPUI's `PlatformDispatcher` for WaOS: UI work runs on the event loop's thread, background work
//! on cooperative worker threads, or on the UI thread when the app is built without threads.
//!
//! Each worker runs its own `wasdk::block_on`, so a background future that awaits a WASI call or
//! starts a `wasdk::spawn` task does so on that worker's executor (wit-bindgen keeps the current
//! task per thread). A worker awaits its wake rather than blocking on the queue, so the tasks
//! started on it keep running while no runnable is ready.

use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::{BinaryHeap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use gpui::{PlatformDispatcher, Priority, RunnableVariant};

use crate::event_loop::{self, MAX_WORK_PER_TURN, Notice};

const BACKGROUND_THREADS: usize = 2;

pub(crate) struct WasdkDispatcher {
    main_thread: ThreadId,
    ui: Mutex<UiQueues>,
    background: Arc<Mutex<BackgroundQueue>>,
    /// Wakes idle workers; `None` when the app has no threads and the UI loop runs background work.
    worker_wakes: Option<async_channel::Sender<()>>,
    wake_sent: AtomicBool,
    notices: mpsc::UnboundedSender<Notice>,
}

#[derive(Default)]
struct UiQueues {
    main: VecDeque<RunnableVariant>,
    timers: BinaryHeap<Reverse<Timer>>,
    sequence: u64,
}

#[derive(Default)]
struct BackgroundQueue {
    runnables: BinaryHeap<QueuedRunnable>,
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
        let background = Arc::default();
        Self {
            main_thread: thread::current().id(),
            ui: Mutex::default(),
            worker_wakes: spawn_workers(&background),
            background,
            wake_sent: AtomicBool::new(false),
            notices,
        }
    }

    pub(crate) fn stop_workers(&self) {
        // Joining could deadlock on a runnable that needs the UI thread to make progress.
        if let Some(worker_wakes) = &self.worker_wakes {
            worker_wakes.close();
        }
    }

    pub(crate) fn next_work(&self, now: Instant) -> Option<RunnableVariant> {
        let mut ui = lock(&self.ui);
        if ui
            .timers
            .peek()
            .is_some_and(|Reverse(timer)| timer.deadline <= now)
        {
            return ui.timers.pop().map(|Reverse(timer)| timer.runnable);
        }
        if let Some(runnable) = ui.main.pop_front() {
            return Some(runnable);
        }
        drop(ui);
        if self.worker_wakes.is_some() {
            return None;
        }
        next_background(&self.background)
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        lock(&self.ui)
            .timers
            .peek()
            .map(|Reverse(timer)| timer.deadline)
    }

    pub(crate) fn has_runnable_work(&self, now: Instant) -> bool {
        let ui = lock(&self.ui);
        !ui.main.is_empty()
            || ui
                .timers
                .peek()
                .is_some_and(|Reverse(timer)| timer.deadline <= now)
            || (self.worker_wakes.is_none() && !lock(&self.background).runnables.is_empty())
    }

    pub(crate) fn take_wake(&self) {
        self.wake_sent.store(false, Ordering::Relaxed);
    }

    fn push_ui(&self, place: impl FnOnce(&mut UiQueues, u64)) {
        {
            let mut ui = lock(&self.ui);
            let sequence = ui.sequence;
            ui.sequence += 1;
            place(&mut ui, sequence);
        }
        self.wake_ui();
    }

    fn wake_ui(&self) {
        // With wit-bindgen's inter-task-wakeup feature, waking the receiver
        // signals a component stream even when block_on is in waitable-set.wait.
        if !self.wake_sent.swap(true, Ordering::Relaxed) {
            let _ = self.notices.unbounded_send(Notice::Wake);
        }
    }
}

impl BackgroundQueue {
    fn push(&mut self, priority: Priority, runnable: RunnableVariant) {
        let sequence = self.sequence;
        self.sequence += 1;
        self.runnables.push(QueuedRunnable {
            rank: rank(priority),
            sequence,
            runnable,
        });
    }

    fn pop(&mut self) -> Option<RunnableVariant> {
        self.runnables.pop().map(|queued| queued.runnable)
    }
}

fn spawn_workers(background: &Arc<Mutex<BackgroundQueue>>) -> Option<async_channel::Sender<()>> {
    // One pending wake per worker is enough: a woken worker runs the queue until it is empty.
    let (wakes, wake) = async_channel::bounded(BACKGROUND_THREADS);
    for index in 0..BACKGROUND_THREADS {
        let background = Arc::clone(background);
        let wake = wake.clone();
        let worker = thread::Builder::new()
            .name(format!("gpui-bg-{index}"))
            .spawn(move || wasdk::block_on(run_worker(background, wake)));
        if worker.is_err() {
            // The default WASI libc has no threads. Keep any workers that did start.
            return (index > 0).then_some(wakes);
        }
    }
    Some(wakes)
}

async fn run_worker(background: Arc<Mutex<BackgroundQueue>>, wake: async_channel::Receiver<()>) {
    while wake.recv().await.is_ok() {
        let mut run = 0;
        while !wake.is_closed()
            && let Some(runnable) = next_background(&background)
        {
            runnable.run();
            run += 1;
            if run % MAX_WORK_PER_TURN == 0 {
                event_loop::yield_turn().await;
            }
        }
    }
}

/// Takes the next background runnable, releasing the queue before it runs.
fn next_background(background: &Mutex<BackgroundQueue>) -> Option<RunnableVariant> {
    lock(background).pop()
}

fn lock<T>(queue: &Mutex<T>) -> MutexGuard<'_, T> {
    queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl PlatformDispatcher for WasdkDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        lock(&self.background).push(priority, runnable);
        match &self.worker_wakes {
            // A full channel already holds a wake for every worker.
            Some(worker_wakes) => _ = worker_wakes.try_send(()),
            None => self.wake_ui(),
        }
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, _priority: Priority) {
        self.push_ui(|ui, _| ui.main.push_back(runnable));
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        let deadline = Instant::now() + duration;
        self.push_ui(|ui, sequence| {
            ui.timers.push(Reverse(Timer {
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
