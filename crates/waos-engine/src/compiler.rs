//! The engine's compiler: what compiles a component into its code folder and loads the code it
//! compiled, made before the engine and handed to it ([`WaOSConfig::compiler`](crate::WaOSConfig::compiler)),
//! so whoever compiles apps' code at their install is handed it without needing the engine, which
//! is made later from what those same parts serve.
//!
//! It holds the process's wasmtime engines: the one apps' code runs on, as the platform's
//! [`CodeExecution`] says; and, where that one interprets but the platform carries prebuilt code
//! in binaries, a native one for that code alone, whose settings are the prebuilt code's own
//! ([`PrebuiltCode::execution`]). Two kinds of code in one process is essential there: iOS runs
//! no native code but what a signed binary carries.
//!
//! The invariants: an engine maps the code its own compiler writes, since they share one wasmtime
//! engine; two compilers made apart are two engines, whose code each maps only where their
//! settings match. And prebuilt code of a component is current, by its content, before its code
//! folder is asked.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use wasmtime::Engine;
use wasmtime::component::Component;

use crate::code_execution::{CodeExecution, CodeExecutionKind};
use crate::code_folder;
use crate::engine::engine_config;
use crate::prebuilt_code::{PrebuiltCode, PrebuiltCodePlace, PrebuiltIndex, ranges_in_binaries};

/// Compiles components into their code folders and loads their code, for the engine made with
/// it. Clones share it.
#[derive(Clone)]
pub struct Compiler {
    /// The engine apps' code runs on.
    engine: Arc<Engine>,
    /// The native engine for prebuilt code in binaries, where `engine` interprets.
    prebuilt_engine: Option<Arc<Engine>>,
    prebuilt: Arc<PrebuiltIndex>,
    code_execution: CodeExecutionKind,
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
    /// it as, and loads `prebuilt` code in place of compiling it.
    pub fn new(
        execution: CodeExecution,
        prebuilt: PrebuiltCode,
        native_unwind_info: bool,
    ) -> Result<Compiler> {
        let binaries = ranges_in_binaries(&prebuilt);
        let code_execution = execution.kind();
        let (engine, prebuilt_engine) = match code_execution {
            CodeExecutionKind::Native => {
                let config = engine_config(&execution, &binaries, native_unwind_info);
                (Engine::new(&config)?, None)
            }
            CodeExecutionKind::Interpreted => {
                let config = engine_config(&execution, &[], native_unwind_info);
                let prebuilt_engine = (!binaries.is_empty())
                    .then(|| {
                        let config =
                            engine_config(&prebuilt.execution, &binaries, native_unwind_info);
                        Engine::new(&config).map(Arc::new)
                    })
                    .transpose()?;
                (Engine::new(&config)?, prebuilt_engine)
            }
        };
        Ok(Compiler {
            engine: Arc::new(engine),
            prebuilt_engine,
            prebuilt: Arc::new(PrebuiltIndex::new(&prebuilt)),
            code_execution,
        })
    }

    /// A compiler for the build step that prebuilds apps' code: it compiles for `target`, a target
    /// triple, with the settings `execution` gives, as the platform's compiler there takes them
    /// ([`native_code_execution`](crate::native_code_execution)).
    pub fn for_target(target: &str, execution: CodeExecution) -> Result<Compiler> {
        let mut config = engine_config(&execution, &[], false);
        (config.target(target))
            .map_err(anyhow::Error::from)
            .with_context(|| format!("compiling for {target}"))?;
        Ok(Compiler {
            code_execution: execution.kind(),
            engine: Arc::new(Engine::new(&config)?),
            prebuilt_engine: None,
            prebuilt: Arc::new(PrebuiltIndex::new(&PrebuiltCode::none())),
        })
    }

    /// How the code it compiles runs.
    pub fn code_execution(&self) -> CodeExecutionKind {
        self.code_execution
    }

    /// Whether the component at `component`, whose code folder is `code`, has current code: its
    /// prebuilt code, or what this compiler writes into `code` for its settings, its way of
    /// running code and its wasmtime. The one check of whether code needs compiling.
    pub fn is_compiled(&self, component: &Path, code: &Path) -> bool {
        self.prebuilt_code(component).is_some() || code_folder::is_compiled(&self.engine, code)
    }

    /// Compiles the component at `component` into `code`, its code folder, as WaOS compiles an app
    /// it installs or one whose code is not current, the one place code is compiled, so that the
    /// engine's `load` maps it; the code other compilers of its kind, native or Pulley's, wrote
    /// there goes. Blocks for seconds, so call it off the main thread.
    pub fn compile(&self, component: &Path, code: &Path) -> Result<()> {
        code_folder::compile(&self.engine, component, code)
    }

    /// The code of `component`'s bytes, compiled, as the build step places it in a binary.
    pub fn compile_bytes(&self, component: &[u8]) -> Result<Vec<u8>> {
        Ok(self.engine.precompile_component(component)?)
    }

    /// The component at `component`, loaded from its prebuilt code where it has some, and from
    /// the code this compiler wrote into `code` otherwise; not compiled where there is neither.
    pub(crate) fn load(&self, component: &Path, code: &Path) -> Result<Component> {
        let shown = component.display();
        match self.prebuilt_code(component) {
            Some((engine, PrebuiltCodePlace::Folder(folder))) => {
                tracing::info!(component = %shown, "loading its prebuilt code, shipped compiled");
                code_folder::load(engine, folder)
            }
            Some((engine, PrebuiltCodePlace::InBinary(bytes))) => {
                tracing::info!(
                    component = %shown,
                    native = !engine.is_pulley(),
                    "loading its prebuilt code in place, in a signed binary"
                );
                code_folder::load_in_place(engine, bytes)
            }
            None => {
                tracing::info!(
                    component = %shown,
                    native = !self.engine.is_pulley(),
                    "loading its code from its code folder"
                );
                code_folder::load(&self.engine, code)
            }
        }
    }

    /// Whether `engine` is one of its engines, which the code it loads runs on.
    pub(crate) fn runs_on(&self, engine: &Engine) -> bool {
        self.engines().any(|own| Engine::same(own, engine))
    }

    /// Its engines, whose epochs every tick moves.
    pub(crate) fn engines(&self) -> impl Iterator<Item = &Arc<Engine>> {
        std::iter::once(&self.engine).chain(&self.prebuilt_engine)
    }

    /// The prebuilt code of the component at `component` and the engine it runs on, where it has
    /// some this process can run: code in a binary on the native engine, a shipped code folder
    /// only where apps' code runs native and it holds code of this engine's settings.
    fn prebuilt_code(&self, component: &Path) -> Option<(&Arc<Engine>, &PrebuiltCodePlace)> {
        let place = self.prebuilt.code_of(component)?;
        let native = (self.code_execution == CodeExecutionKind::Native).then_some(&self.engine);
        let engine = match place {
            PrebuiltCodePlace::InBinary(_) => self.prebuilt_engine.as_ref().or(native)?,
            PrebuiltCodePlace::Folder(folder) => {
                native.filter(|engine| code_folder::is_compiled(engine, folder))?
            }
        };
        Some((engine, place))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sha2::{Digest, Sha256};

    use super::*;
    use crate::prebuilt_code::PrebuiltApp;

    /// A component, as text, which the engine compiles as it does a binary.
    const COMPONENT: &[u8] = b"(component)";
    /// Another component of the same length, whose digest differs.
    const ANOTHER: &[u8] = b"(component )";

    fn compiler(prebuilt: PrebuiltCode) -> Compiler {
        Compiler::new(CodeExecution::default(), prebuilt, false).unwrap()
    }

    /// Prebuilt code for `COMPONENT`, compiled into a code folder in `folder`, as a platform ships.
    fn prebuilt_in(folder: &Path) -> PrebuiltCode {
        let (component, code) = (folder.join("shipped.wat"), folder.join("shipped"));
        fs::write(&component, COMPONENT).unwrap();
        compiler(PrebuiltCode::none())
            .compile(&component, &code)
            .unwrap();
        PrebuiltCode {
            execution: CodeExecution::default(),
            apps: vec![PrebuiltApp {
                component_sha256: Sha256::digest(COMPONENT).into(),
                component_len: COMPONENT.len() as u64,
                code: PrebuiltCodePlace::Folder(code),
            }],
        }
    }

    #[test]
    fn a_component_of_the_prebuilt_content_loads_its_prebuilt_code() {
        let folder = tempfile::tempdir().unwrap();
        let compiler = compiler(prebuilt_in(folder.path()));
        let (component, code) = (folder.path().join("app.wat"), folder.path().join("code"));
        fs::write(&component, COMPONENT).unwrap();

        assert!(
            compiler.is_compiled(&component, &code),
            "current with nothing compiled"
        );
        compiler.load(&component, &code).expect("it loads");
        assert!(!code.exists(), "its own code folder untouched");
    }

    #[test]
    fn a_component_of_other_content_has_no_prebuilt_code() {
        let folder = tempfile::tempdir().unwrap();
        let compiler = compiler(prebuilt_in(folder.path()));
        let (component, code) = (folder.path().join("app.wat"), folder.path().join("code"));
        fs::write(&component, ANOTHER).unwrap();

        assert!(!compiler.is_compiled(&component, &code));
    }
}
