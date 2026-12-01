//! How apps' code runs: compiled to this machine's code, or interpreted by wasmtime's Pulley where
//! the system gives an app no executable memory. Whoever makes the engine decides, for the system
//! it runs on, and hands the engine the value; the engine never asks the system. The one wasmtime
//! engine fixes its target when it is made, so the way code runs is decided once, there.
//!
//! The invariant: every wasmtime setting that depends on how code runs is derived here, from the
//! value ([`WasmtimeSettings::of`]), never from the system the engine is built for.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use wasmtime::Config;

use crate::prebuilt_code::CodeMemoryBesideBinaries;
pub use wasmtime::CustomCodeMemory;

/// How apps' code runs, which the platform decides when it makes the engine.
#[derive(Clone)]
pub enum CodeExecution {
    /// Compiled to this machine's code, in an address space as `address_space` says. `memory`
    /// makes the code executable where the system needs help with it, as iOS does from a
    /// debugger; none is the system's own way, wasmtime's `mprotect`.
    Native {
        memory: Option<Arc<dyn CustomCodeMemory>>,
        address_space: AddressSpace,
    },
    /// Interpreted by wasmtime's Pulley, where the system gives an app no executable memory.
    /// Many times slower than native code; only an engine built with Pulley, as iOS's is, runs it.
    Interpreted,
}

impl Default for CodeExecution {
    /// Native code made executable the system's own way, in a large address space: a desktop's
    /// and Android's way.
    fn default() -> CodeExecution {
        CodeExecution::Native {
            memory: None,
            address_space: AddressSpace::Large,
        }
    }
}

impl fmt::Debug for CodeExecution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodeExecution::Native {
                memory,
                address_space,
            } => f
                .debug_struct("Native")
                .field("memory", &memory.as_ref().map(|_| "custom"))
                .field("address_space", address_space)
                .finish(),
            CodeExecution::Interpreted => f.write_str("Interpreted"),
        }
    }
}

impl CodeExecution {
    /// Native code made executable by `memory`, where the system needs help with it; interpreted
    /// code as it is.
    pub fn with_code_memory(self, memory: Arc<dyn CustomCodeMemory>) -> CodeExecution {
        match self {
            CodeExecution::Native { address_space, .. } => CodeExecution::Native {
                memory: Some(memory),
                address_space,
            },
            CodeExecution::Interpreted => CodeExecution::Interpreted,
        }
    }

    /// Which of the two ways it is.
    pub fn kind(&self) -> CodeExecutionKind {
        match self {
            CodeExecution::Native { .. } => CodeExecutionKind::Native,
            CodeExecution::Interpreted => CodeExecutionKind::Interpreted,
        }
    }

    /// Sets `config` up to run code this way, and the prebuilt code in `binaries` in place where
    /// it runs native code: that code memory leaves those alone, and makes other code executable
    /// as this way's memory does, or refuses it where `binaries` are the only code it may run.
    pub(crate) fn configure(&self, config: &mut Config, binaries: &[Range<usize>]) {
        WasmtimeSettings::of(self).apply(config);
        let CodeExecution::Native { memory, .. } = self else {
            return;
        };
        let memory = if binaries.is_empty() {
            memory.clone()
        } else {
            let beside = CodeMemoryBesideBinaries {
                binaries: binaries.to_vec(),
                other: memory.clone(),
            };
            Some(Arc::new(beside) as Arc<dyn CustomCodeMemory>)
        };
        config.with_custom_code_memory(memory);
    }
}

/// The settings native code takes on `target`, a target triple: decided here once, for the build
/// step that prebuilds apps' code and for the platform at start alike, so the code one compiles is
/// the code the other runs. A small address space on iOS, which gives an app a few gigabytes of it
/// in all; a large one elsewhere. Its code memory is the platform's to add, as an iPhone's
/// debugger-prepared memory.
pub fn native_code_execution(target: &str) -> anyhow::Result<CodeExecution> {
    let triple: target_lexicon::Triple = (target.parse())
        .map_err(|error| anyhow::anyhow!("{target} is no target triple: {error}"))?;
    let address_space = match triple.operating_system {
        target_lexicon::OperatingSystem::IOS(_) => AddressSpace::Small,
        _ => AddressSpace::Large,
    };
    Ok(CodeExecution::Native {
        memory: None,
        address_space,
    })
}

/// Which way apps' code runs, as an engine reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeExecutionKind {
    Native,
    Interpreted,
}

/// How much address space the system gives an app, which decides how much each app's memory
/// reserves: a platform's fact, which matters to native code alone, since Pulley checks every
/// access itself whatever is reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressSpace {
    /// A desktop's or Android's: each memory reserves wasmtime's 4 GiB and guard pages, so most
    /// bounds checks are left to faults.
    Large,
    /// iOS's few gigabytes for an app in all, where the second app's 4 GiB failed to map: each
    /// memory reserves what it holds and room to grow.
    Small,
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
    /// check: Zed's native code is 416 MB with them against 830 MB without.
    signals_based_traps: bool,
    /// Whether wasmtime catches those faults through Mach exception ports rather than signals.
    mach_ports: bool,
    /// Whether each memory reserves only what it holds and room to grow.
    small_reservation: bool,
}

impl WasmtimeSettings {
    /// The settings `execution` takes.
    ///
    /// Native code whose memory needs help, as iOS's from a debugger, catches its traps through
    /// Mach exception ports on each thread that runs it, which the system asks before an attached
    /// debugger's task-wide ports, so a trap never stops in the debugger; iOS's sandbox lets an app
    /// start no child process. Other native code catches them by signals: on macOS a child's
    /// `SIGCHLD` can interrupt wasmtime's exception thread as it reads the trapping thread's
    /// registers, which ends the process.
    fn of(execution: &CodeExecution) -> WasmtimeSettings {
        match execution {
            CodeExecution::Native {
                memory,
                address_space,
            } => WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                mach_ports: memory.is_some(),
                small_reservation: *address_space == AddressSpace::Small,
            },
            // Pulley checks every access and traps itself; it catches no fault.
            CodeExecution::Interpreted => WasmtimeSettings {
                target: Some("pulley64"),
                signals_based_traps: false,
                mach_ports: false,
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
        config.macos_use_mach_ports(self.mach_ports);
        if self.small_reservation {
            config.memory_reservation(0);
            config.memory_reservation_for_growth(GROWTH_IN_A_SMALL_RESERVATION);
        }
    }
}

#[cfg(test)]
mod tests {
    use wasmtime::{Engine, Instance, Module, Store, Trap};

    use super::*;

    /// Code memory that is never asked anything: what a test hands to see the settings it takes.
    struct UnusedCodeMemory;

    impl CustomCodeMemory for UnusedCodeMemory {
        fn required_alignment(&self) -> usize {
            unreachable!("only the settings are read")
        }
        fn publish_executable(&self, _: *const u8, _: usize) -> wasmtime::Result<()> {
            unreachable!("only the settings are read")
        }
        fn unpublish_executable(&self, _: *const u8, _: usize) -> wasmtime::Result<()> {
            unreachable!("only the settings are read")
        }
    }

    #[test]
    fn interpreted_code_runs_on_pulley_without_faults_in_a_small_reservation() {
        assert_eq!(
            WasmtimeSettings::of(&CodeExecution::Interpreted),
            WasmtimeSettings {
                target: Some("pulley64"),
                signals_based_traps: false,
                mach_ports: false,
                small_reservation: true,
            }
        );
    }

    #[test]
    fn native_code_the_system_makes_executable_traps_by_signals() {
        assert_eq!(
            WasmtimeSettings::of(&CodeExecution::default()),
            WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                mach_ports: false,
                small_reservation: false,
            }
        );
    }

    #[test]
    fn native_code_in_memory_that_needs_help_traps_through_mach_ports() {
        let execution = CodeExecution::Native {
            memory: Some(Arc::new(UnusedCodeMemory)),
            address_space: AddressSpace::Small,
        };
        assert_eq!(
            WasmtimeSettings::of(&execution),
            WasmtimeSettings {
                target: None,
                signals_based_traps: true,
                mach_ports: true,
                small_reservation: true,
            }
        );
    }

    #[test]
    fn native_code_on_ios_takes_a_small_address_space_and_elsewhere_a_large_one() {
        let address_space = |target| match native_code_execution(target).unwrap() {
            CodeExecution::Native { address_space, .. } => address_space,
            CodeExecution::Interpreted => panic!("native code"),
        };
        assert_eq!(address_space("aarch64-apple-ios"), AddressSpace::Small);
        assert_eq!(address_space("aarch64-apple-darwin"), AddressSpace::Large);
        assert_eq!(address_space("aarch64-linux-android"), AddressSpace::Large);
    }

    #[test]
    fn native_code_in_a_small_reservation_traps_an_access_out_of_bounds() {
        let mut config = Config::new();
        CodeExecution::Native {
            memory: None,
            address_space: AddressSpace::Small,
        }
        .configure(&mut config, &[]);
        let engine = Engine::new(&config).unwrap();
        let module = Module::new(
            &engine,
            r#"(module
                (memory 1)
                (func (export "read_past_the_end") (result i32)
                    (i32.load (i32.const 65536))))"#,
        )
        .unwrap();
        let mut store = Store::new(&engine, ());
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let read_past_the_end = instance
            .get_typed_func::<(), i32>(&mut store, "read_past_the_end")
            .unwrap();

        let error = read_past_the_end.call(&mut store, ()).unwrap_err();

        assert_eq!(error.downcast_ref::<Trap>(), Some(&Trap::MemoryOutOfBounds));
    }
}
