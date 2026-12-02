//! The engine's compiler: what compiles a component into its code folder, made before the engine
//! and handed to it ([`WaOSConfig::compiler`](crate::WaOSConfig::compiler)), so whoever compiles
//! apps' code at their install is handed it without needing the engine, which is made later from
//! what those same parts serve.
//!
//! The invariant: an engine maps the code its own compiler writes, since they share one wasmtime
//! engine; two compilers made apart are two engines, whose code each maps only where their
//! settings match.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use wasmtime::Engine;

use crate::code_execution::{CodeError, CodeExecution, SignedCodeMemory};
use crate::code_folder::{self, Keeping, SignedLibraries};
use crate::engine::engine_config;

/// Compiles components into their code folders, for the engine made with it. Clones share it.
#[derive(Clone)]
pub struct Compiler {
    engine: Arc<Engine>,
    /// The libraries its code runs from, where the system runs code only from a signed library.
    signed: Option<Arc<SignedLibraries>>,
}

impl Compiler {
    /// A compiler, compiling with native unwind information where `native_unwind_info` asks
    /// (wasmtime's `Config::native_unwind_info`): what a native profiler or debugger needs to walk
    /// through a program's frames, and nothing else does, wasmtime's own backtraces of a program
    /// among them. Off unless asked for: macOS's unwinder lets go of each compiled function's
    /// information one at a time, at a cost that grows with the square of their number, so a
    /// large program takes seconds to drop with it (the gallery's debug build, 7 s against 2 ms).
    /// Always on Windows, whose exception handling needs it, and where wasmtime refuses it off.
    /// It compiles for apps' code to run as `execution` says, which the engine made with it runs
    /// it as.
    pub fn new(execution: CodeExecution, native_unwind_info: bool) -> Result<Compiler> {
        let signed = execution.signed().map(|code| {
            Arc::new(SignedLibraries {
                code: Arc::clone(code),
                memory: Arc::new(SignedCodeMemory::default()),
            })
        });
        let memory = signed.as_ref().map(|signed| Arc::clone(&signed.memory));
        let config = engine_config(&execution, memory, native_unwind_info);
        Ok(Compiler {
            engine: Arc::new(Engine::new(&config)?),
            signed,
        })
    }

    /// Whether `code`, a component's code folder, holds current code: what this compiler writes,
    /// for its settings, its way of running code and its wasmtime, so that the engine's `load`
    /// maps it without compiling. The one check of whether code needs compiling.
    pub fn is_compiled(&self, code: &Path) -> bool {
        code_folder::is_compiled(self.keeping(), code)
    }

    /// Compiles the component at `component` into `code`, its code folder, as WaOS compiles an app
    /// it installs or one whose code is not current, the one place code is compiled, so that the
    /// engine's `load` maps it; the code other compilers of its kind, native or Pulley's, wrote
    /// there goes. Blocks for seconds, so call it off the main thread.
    pub fn compile(&self, component: &Path, code: &Path) -> Result<(), CodeError> {
        code_folder::compile(self.keeping(), component, code)
    }

    /// Compiles `component`, a component's bytes, into `code`, its code folder, as
    /// [`compile`](Self::compile) does a component's file: for a component that has no file of
    /// its own, as a command an app holds, whose folder is named by its content. Blocks for
    /// seconds.
    pub(crate) fn compile_bytes(&self, component: &[u8], code: &Path) -> Result<(), CodeError> {
        code_folder::compile_bytes(self.keeping(), component, code)
    }

    /// The component whose code is in `code`, its code folder, loaded as this compiler keeps it:
    /// mapped from its file, or opened from its signed library; not compiled where `code` holds
    /// no current code.
    pub(crate) fn load(&self, code: &Path) -> Result<wasmtime::component::Component, CodeError> {
        code_folder::load(self.keeping(), code)
    }

    /// How it keeps its code.
    fn keeping(&self) -> Keeping<'_> {
        Keeping {
            engine: &self.engine,
            signed: self.signed.as_deref(),
        }
    }

    /// The wasmtime engine it compiles for, which the engine made with it runs on.
    pub(crate) fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }
}
