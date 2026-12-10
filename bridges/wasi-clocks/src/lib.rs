//! Standalone WASI 0.3 clocks bridge (`monotonic-clock`, `system-clock`).
//!
//! Projects `&mut ProcessHandle` into `ClocksView<'_>` via Wasmtime's `HasData`.
//! Owns the private capability keys via `with_clocks`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use waos_cap_clocks::{MonotonicClock, SystemClock};
use waos_kernel::{ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker};

const MONOTONIC_PATH: &str = "/svc/clocks.monotonic";
const SYSTEM_PATH: &str = "/svc/clocks.system";

/// Registers monotonic and system clock capabilities in `ProcessEnv`.
pub fn with_clocks(
    env: ProcessEnv,
    monotonic: Arc<dyn MonotonicClock>,
    system: Arc<dyn SystemClock>,
) -> ProcessEnv {
    env.bind(MONOTONIC_PATH, monotonic)
        .bind(SYSTEM_PATH, system)
}

pub struct ClocksHost;

impl HasData for ClocksHost {
    type Data<'a> = ClocksView<'a>;
}

pub struct ClocksView<'a>(pub &'a mut ProcessHandle);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:clocks-host;
            world host {
                import wasi:clocks/types@0.3.0;
                import wasi:clocks/monotonic-clock@0.3.0;
                import wasi:clocks/system-clock@0.3.0;
            }
        ",
        path: ["wit/wasi-clocks"],
        imports: {
            default: trappable,
        },
    });
}

use bindings::wasi::clocks::{
    monotonic_clock,
    system_clock::{self, Instant},
    types::Duration,
};

pub struct ClocksBridge;

impl Interface for ClocksBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        monotonic_clock::add_to_linker::<WasmProcess, ClocksHost>(linker, |wp| {
            ClocksView(wp.process_mut())
        })?;
        system_clock::add_to_linker::<WasmProcess, ClocksHost>(linker, |wp| {
            ClocksView(wp.process_mut())
        })
    }
}

impl monotonic_clock::Host for ClocksView<'_> {
    fn now(&mut self) -> wasmtime::Result<monotonic_clock::Mark> {
        Ok(require_monotonic(self.0)?.now_nanos())
    }

    fn get_resolution(&mut self) -> wasmtime::Result<Duration> {
        Ok(require_monotonic(self.0)?.resolution_nanos())
    }
}

impl<T: Send + 'static> monotonic_clock::HostWithStore<T> for ClocksHost {
    async fn wait_until(
        accessor: &Accessor<T, Self>,
        when: monotonic_clock::Mark,
    ) -> wasmtime::Result<()> {
        let clock = accessor.with(|mut access| require_monotonic(access.get().0))?;
        clock.wait_until(when).await;
        Ok(())
    }

    async fn wait_for(accessor: &Accessor<T, Self>, how_long: Duration) -> wasmtime::Result<()> {
        let clock = accessor.with(|mut access| require_monotonic(access.get().0))?;
        clock.wait_for(how_long).await;
        Ok(())
    }
}

impl system_clock::Host for ClocksView<'_> {
    fn now(&mut self) -> wasmtime::Result<Instant> {
        let now = require_system(self.0)?.now();
        Ok(to_instant(now))
    }

    fn get_resolution(&mut self) -> wasmtime::Result<Duration> {
        Ok(require_system(self.0)?.resolution_nanos())
    }
}

fn require_monotonic(process: &ProcessHandle) -> wasmtime::Result<Arc<dyn MonotonicClock>> {
    process
        .namespace()
        .get::<dyn MonotonicClock>(MONOTONIC_PATH)
        .ok_or_else(|| wasmtime::format_err!("process was not granted a monotonic clock"))
}

fn require_system(process: &ProcessHandle) -> wasmtime::Result<Arc<dyn SystemClock>> {
    process
        .namespace()
        .get::<dyn SystemClock>(SYSTEM_PATH)
        .ok_or_else(|| wasmtime::format_err!("process was not granted a system clock"))
}

fn to_instant(time: SystemTime) -> Instant {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => Instant {
            seconds: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            nanoseconds: d.subsec_nanos(),
        },
        Err(e) => {
            let d = e.duration();
            let secs = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            if d.subsec_nanos() == 0 {
                Instant {
                    seconds: -secs,
                    nanoseconds: 0,
                }
            } else {
                Instant {
                    seconds: -secs - 1,
                    nanoseconds: 1_000_000_000 - d.subsec_nanos(),
                }
            }
        }
    }
}
