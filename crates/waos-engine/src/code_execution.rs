//! How apps' code runs: compiled to this machine's code, or interpreted by wasmtime's Pulley where
//! the system gives an app no executable memory. Whoever makes the engine decides, for the system
//! it runs on, and hands the engine the value; the engine never asks the system. The one wasmtime
//! engine fixes its target when it is made, so the way code runs is decided once, there.
//!
//! The invariant: every wasmtime setting that depends on how code runs is derived here, from the
//! value ([`WasmtimeSettings::of`]), never from the system the engine is built for.

use wasmtime::Config;

/// How apps' code runs, which the platform decides when it makes the engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodeExecution {
    /// Compiled to this machine's code, which the system makes executable: a desktop's and
    /// Android's way.
    #[default]
    Native,
    /// Interpreted by wasmtime's Pulley, where the system gives an app no executable memory, as
    /// iOS. Many times slower than native code; only an engine built with Pulley, as iOS's is,
    /// runs it.
    Interpreted,
}

impl CodeExecution {
    /// Sets `config` up to run code this way.
    pub(crate) fn configure(self, config: &mut Config) {
        WasmtimeSettings::of(self).apply(config);
    }
}

/// Room for a memory in a small reservation to grow before it is moved and copied: a move per
/// 256 MiB grown keeps copies rare, and a dozen apps still fit in iOS's address space.
const GROWTH_IN_A_SMALL_RESERVATION: u64 = 256 << 20;

/// The wasmtime settings a way of running code takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WasmtimeSettings {
    /// The target code is compiled to; none for this machine's own.
    target: Option<&'static str>,
    /// Whether traps are faults wasmtime catches, rather than a call into the runtime at each
    /// check.
    signals_based_traps: bool,
    /// Whether each memory reserves only what it holds and room to grow, rather than wasmtime's
    /// 4 GiB and guard pages.
    small_reservation: bool,
}

impl WasmtimeSettings {
    /// The settings `execution` takes.
    fn of(execution: CodeExecution) -> WasmtimeSettings {
        match execution {
            CodeExecution::Native => WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                small_reservation: false,
            },
            // Pulley checks every access and traps itself, so it catches no fault, and the large
            // reservation buys it nothing: iOS gives an app a few gigabytes of address space in
            // all, where the second app's 4 GiB failed to map.
            CodeExecution::Interpreted => WasmtimeSettings {
                target: Some("pulley64"),
                signals_based_traps: false,
                small_reservation: true,
            },
        }
    }

    /// Sets `config` up with these settings.
    fn apply(self, config: &mut Config) {
        if let Some(target) = self.target {
            config
                .target(target)
                .expect("the target is one wasmtime names");
        }
        config.signals_based_traps(self.signals_based_traps);
        if self.small_reservation {
            config.memory_reservation(0);
            config.memory_reservation_for_growth(GROWTH_IN_A_SMALL_RESERVATION);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreted_code_runs_on_pulley_without_faults_in_a_small_reservation() {
        assert_eq!(
            WasmtimeSettings::of(CodeExecution::Interpreted),
            WasmtimeSettings {
                target: Some("pulley64"),
                signals_based_traps: false,
                small_reservation: true,
            }
        );
    }

    #[test]
    fn native_code_traps_by_faults_in_wasmtime_s_large_reservation() {
        assert_eq!(
            WasmtimeSettings::of(CodeExecution::Native),
            WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                small_reservation: false,
            }
        );
    }
}
