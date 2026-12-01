//! The tick: at each 100 ms of the engine's time (`engine_time`), the clock ticks (a view's spare
//! hardware buffers go, a program's sound is read, and each interval of the clock hears it, as the
//! app instances' freeze rule does), then the epoch moves on, which interrupts every running
//! program once, so that what a store can only tell the engine from the inside, its fuel, reaches
//! the program's stats, and so that a freeze takes. With real time the engine's own thread ticks;
//! with time a test moves, the move runs each tick it passes.
//!
//! The invariant: a tick holds the engine weakly, so neither the thread nor a test's time keeps
//! it alive, and the thread ends with it.

use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use wasmtime::Engine;

use crate::engine_time::EngineClock;

/// How often every program is interrupted for its fuel to be read, and how often the clock ticks,
/// a freeze decided at one of them: often enough for a panel of what programs cost, rare
/// enough to cost nothing.
pub(crate) const TICK: Duration = Duration::from_millis(100);

/// What a tick moves: the wasmtime engines whose epochs it moves, every one programs run on, and
/// the clock whose listeners it runs.
pub(crate) struct Ticks {
    engines: Vec<Weak<Engine>>,
    clock: EngineClock,
}

impl Ticks {
    pub(crate) fn new(engines: &[Arc<Engine>], clock: EngineClock) -> Ticks {
        Ticks {
            engines: engines.iter().map(Arc::downgrade).collect(),
            clock,
        }
    }

    /// One tick, at the clock's time now: the clock's, then the epochs. Answers false once the
    /// engines are gone, and does nothing then.
    pub(crate) fn run(&self) -> bool {
        let engines: Option<Vec<Arc<Engine>>> = self.engines.iter().map(Weak::upgrade).collect();
        let Some(engines) = engines else {
            return false;
        };
        self.clock.tick(self.clock.now());
        for engine in engines {
            engine.increment_epoch();
        }
        true
    }
}

/// Runs `ticks` every [`TICK`] of real time on a thread of their own, until the engine is
/// dropped.
pub(crate) fn tick_in_real_time(ticks: Ticks) {
    thread::Builder::new()
        .name("epoch tick".into())
        .spawn(move || {
            loop {
                thread::sleep(TICK);
                if !ticks.run() {
                    return;
                }
            }
        })
        .expect("a thread for the epoch tick");
}
