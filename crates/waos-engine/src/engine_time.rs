//! The engine's time: one clock ([`EngineClock`]) that when a program was hidden or shown, which
//! its freeze is decided by, when a view's spare hardware buffers go and when a program's sound is
//! read, all read; and what moves it, which runs the tick at each 100 ms it passes (`epoch`). The
//! engine's own thread moves real time ([`EngineTime::Real`]); a test moves time it keeps
//! ([`EngineTime::Manual`]), as Waft's tests move their `AppCell`'s clock and Flutter's
//! `FakeAsync.elapse` moves its own. Whoever waits in the engine's time outside it waits on an
//! [`Interval`] of the clock, in tokio's words. A program's own clock (`clock`), which its
//! `wasi:clocks` and its sleeps are on, is real time either way.
//!
//! The invariants a later editor will break: nothing the engine decides by time reads the
//! system's clock but through [`EngineClock`], so a test that moves time moves all of it; and the
//! ticks a move passes run in order, each with the clock at its own moment, as the thread would
//! have run them.

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use tokio::sync::watch;
use wasmtime::Engine;

use crate::epoch::{self, TICK, Ticks};
use crate::sync::locked;

/// What moves the engine's time.
#[derive(Clone, Debug)]
pub enum EngineTime {
    /// The engine's own thread, every 100 ms: how an app runs.
    Real,
    /// A test, through the handle it keeps: nothing moves until it says.
    Manual(ManualTime),
}

impl EngineTime {
    /// The clock of an engine on this time, whose ticks run its listeners and move `engine`'s epoch
    /// from now on: on a thread of their own, or as the test moves the time. A test's time moves
    /// one engine; another engine made with it is refused.
    pub(crate) fn start(&self, engines: &[Arc<Engine>]) -> Result<EngineClock> {
        let clock = match self {
            EngineTime::Real => EngineClock::real(),
            EngineTime::Manual(time) => time.clock(),
        };
        let ticks = Ticks::new(engines, clock.clone());
        match self {
            EngineTime::Real => epoch::tick_in_real_time(ticks),
            EngineTime::Manual(time) => {
                ensure!(time.drive(ticks), "this ManualTime moves another engine");
            }
        }
        Ok(clock)
    }
}

/// Time a test moves, for one engine: the handle the test keeps, as Waft's tests keep their
/// `AppCell`. Its clones move the same time.
#[derive(Clone)]
pub struct ManualTime(Arc<Manual>);

struct Manual {
    /// The moment the engine's clock reads.
    now: Arc<Mutex<Instant>>,
    /// How far time has moved since the last tick ran, held while a move runs, so moves from two
    /// threads run their ticks one after the other.
    since_tick: Mutex<Duration>,
    /// What each tick moves, once an engine is made with this time.
    ticks: OnceLock<Ticks>,
}

/// The engine's clock, real time or the time a test moves, which every clone reads; its ticks,
/// every 100 ms of it, run what listens to them and every [`Interval`] of it.
#[derive(Clone)]
pub struct EngineClock(Arc<ClockParts>);

struct ClockParts {
    source: Source,
    /// What runs at every tick, held weakly: a listener dropped by its owner runs no more.
    listeners: Mutex<Vec<Weak<TickListener>>>,
    /// The clock's time at its last tick, which each interval waits on.
    ticks: watch::Sender<Instant>,
}

/// What runs at a tick of the engine's clock, inside the engine, with the clock's time then.
pub(crate) type TickListener = dyn Fn(Instant) + Send + Sync;

/// Ticks of the engine's clock a period apart, as tokio's `Interval` ticks on the system's: the
/// first at once, each later one at the clock's first tick at or after its time, so a period
/// shorter than the clock's 100 ms ticks at each of them. A tick nobody waited for is not made
/// up: the next comes a period after the one answered, as tokio's `MissedTickBehavior::Delay`.
pub struct Interval {
    clock: EngineClock,
    ticks: watch::Receiver<Instant>,
    period: Duration,
    /// When the next tick is due; none before the first.
    next: Option<Instant>,
}

enum Source {
    Real,
    Manual(Arc<Mutex<Instant>>),
}

impl ManualTime {
    /// Time standing at the moment it is made, until a test moves it.
    pub fn new() -> ManualTime {
        ManualTime(Arc::new(Manual {
            now: Arc::new(Mutex::new(Instant::now())),
            since_tick: Mutex::new(Duration::ZERO),
            ticks: OnceLock::new(),
        }))
    }

    /// Moves time by `by`, running each 100 ms tick on the way, in order: the clock's, then the
    /// epoch.
    pub fn elapse(&self, by: Duration) {
        let mut since_tick = locked(&self.0.since_tick);
        let mut left = by;
        while *since_tick + left >= TICK {
            let to_tick = TICK - *since_tick;
            self.advance(to_tick);
            left -= to_tick;
            *since_tick = Duration::ZERO;
            if let Some(ticks) = self.0.ticks.get() {
                ticks.run();
            }
        }
        self.advance(left);
        *since_tick += left;
    }

    /// The clock an engine made with this time reads.
    pub(crate) fn clock(&self) -> EngineClock {
        EngineClock::with_source(Source::Manual(Arc::clone(&self.0.now)))
    }

    /// Lets this time move the engine `ticks` belong to; answers false when it moves another
    /// already.
    fn drive(&self, ticks: Ticks) -> bool {
        self.0.ticks.set(ticks).is_ok()
    }

    fn advance(&self, by: Duration) {
        *locked(&self.0.now) += by;
    }
}

impl Default for ManualTime {
    fn default() -> ManualTime {
        ManualTime::new()
    }
}

impl fmt::Debug for ManualTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManualTime")
            .field("now", &*locked(&self.0.now))
            .finish()
    }
}

impl EngineClock {
    /// The system's clock.
    pub(crate) fn real() -> EngineClock {
        EngineClock::with_source(Source::Real)
    }

    fn with_source(source: Source) -> EngineClock {
        let now = source.now();
        EngineClock(Arc::new(ClockParts {
            source,
            listeners: Mutex::default(),
            ticks: watch::Sender::new(now),
        }))
    }

    /// The clock's time now.
    pub fn now(&self) -> Instant {
        self.0.source.now()
    }

    /// Ticks of the clock `period` apart from now on.
    pub fn interval(&self, period: Duration) -> Interval {
        Interval {
            clock: self.clone(),
            ticks: self.0.ticks.subscribe(),
            period,
            next: None,
        }
    }

    /// Runs `listener` at every tick from now on, for as long as its owner holds it.
    pub(crate) fn add_tick_listener(&self, listener: &Arc<TickListener>) {
        locked(&self.0.listeners).push(Arc::downgrade(listener));
    }

    /// One tick, with the clock at `now`: every listener held runs, the dropped ones forgotten,
    /// and every interval hears it.
    pub(crate) fn tick(&self, now: Instant) {
        let listeners: Vec<Arc<TickListener>> = {
            let mut listeners = locked(&self.0.listeners);
            listeners.retain(|listener| listener.strong_count() > 0);
            listeners.iter().filter_map(Weak::upgrade).collect()
        };
        for listener in listeners {
            listener(now);
        }
        self.0.ticks.send_replace(now);
    }
}

impl Source {
    fn now(&self) -> Instant {
        match self {
            Source::Real => Instant::now(),
            Source::Manual(now) => *locked(now),
        }
    }
}

impl Interval {
    /// Waits for the next tick, and answers the clock's time at it.
    pub async fn tick(&mut self) -> Instant {
        let Some(next) = self.next else {
            let now = self.clock.now();
            self.next = Some(now + self.period);
            return now;
        };
        loop {
            let now = *self.ticks.borrow_and_update();
            if now >= next {
                self.next = Some(now + self.period);
                return now;
            }
            // The interval holds the clock, so its ticks never stop being sent.
            let _ = self.ticks.changed().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures::FutureExt;

    use super::*;
    use crate::code_execution::CodeExecution;
    use crate::engine::engine_config;

    #[test]
    fn manual_time_stands_until_moved() {
        let time = ManualTime::new();
        let clock = time.clock();
        let before = clock.now();
        assert_eq!(clock.now(), before);
        time.elapse(Duration::from_millis(250));
        assert_eq!(clock.now() - before, Duration::from_millis(250));
    }

    #[test]
    fn moving_time_runs_each_tick_it_passes_at_its_own_moment() {
        let time = ManualTime::new();
        let engine =
            Arc::new(Engine::new(&engine_config(&CodeExecution::default(), &[], false)).unwrap());
        let clock = EngineTime::Manual(time.clone())
            .start(std::slice::from_ref(&engine))
            .unwrap();
        let start = clock.now();
        let ticks = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&ticks);
        let listener: Arc<TickListener> =
            Arc::new(move |now| kept.lock().unwrap().push(now - start));
        clock.add_tick_listener(&listener);
        time.elapse(Duration::from_millis(250));
        time.elapse(Duration::from_millis(50));
        let millis = |millis| Duration::from_millis(millis);
        assert_eq!(
            *ticks.lock().unwrap(),
            [millis(100), millis(200), millis(300)]
        );
        assert!(
            EngineTime::Manual(time)
                .start(std::slice::from_ref(&engine))
                .is_err(),
            "one engine for one time"
        );
    }

    #[test]
    fn a_tick_listener_runs_while_held_and_not_once_dropped() {
        let clock = EngineClock::real();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        let listener: Arc<TickListener> = Arc::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        clock.add_tick_listener(&listener);
        clock.tick(clock.now());
        drop(listener);
        clock.tick(clock.now());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_interval_ticks_at_once_then_at_the_clocks_first_tick_a_period_on() {
        let time = ManualTime::new();
        let engine =
            Arc::new(Engine::new(&engine_config(&CodeExecution::default(), &[], false)).unwrap());
        let clock = EngineTime::Manual(time.clone())
            .start(std::slice::from_ref(&engine))
            .unwrap();
        let start = clock.now();
        let mut interval = clock.interval(Duration::from_millis(250));
        let first = interval.tick().now_or_never().expect("the first at once");
        assert_eq!(first, start);
        let mut second = Box::pin(interval.tick());
        time.elapse(Duration::from_millis(200));
        assert_eq!((&mut second).now_or_never(), None, "not before its time");
        time.elapse(Duration::from_millis(100));
        assert_eq!(
            second.now_or_never(),
            Some(start + Duration::from_millis(300)),
            "at the first tick at or after it"
        );
    }
}
