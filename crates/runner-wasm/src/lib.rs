//! Decoupled WebAssembly component runner.
//!
//! Stores [`WasmProcess`] (a kernel [`ProcessHandle`] plus store-local per-bridge session state)
//! in Wasmtime's `Store<WasmProcess>` and `Linker<WasmProcess>`. Individual WIT bridges live in
//! separate crates and project `&mut WasmProcess` into their own local view struct via Wasmtime's
//! `HasData`.

mod cache;
mod signed_code;
mod stream;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use cache::CodeCache;
pub use signed_code::SignedCodeLoader;
use signed_code::SignedCodeMemory;
pub use stream::stream_reader;
use waos_kernel::{ProcessHandle, StartError};
use wasmtime::component::{Component, Instance, InstancePre, Linker, TypedFunc};
use wasmtime::{Config, Engine, Store};

/// Host-side session state for a single running WebAssembly component (`Store<WasmProcess>`).
///
/// Combines the kernel [`ProcessHandle`] (cross-process capabilities, namespace, kernel handles)
/// with per-bridge session state owned exclusively by this Wasmtime `Store` (zero locks, zero
/// `Arc`, dropped automatically when the component exits).
pub struct WasmProcess {
    process: ProcessHandle,
    bridge_state: HashMap<TypeId, Box<dyn Any + Send>>,
}

impl WasmProcess {
    pub fn new(process: ProcessHandle) -> Self {
        Self {
            process,
            bridge_state: HashMap::new(),
        }
    }

    pub fn process(&self) -> &ProcessHandle {
        &self.process
    }

    pub fn process_mut(&mut self) -> &mut ProcessHandle {
        &mut self.process
    }

    /// Returns mutable access to this bridge's store-local session state, lazily initializing it
    /// with `T::default()` on first access.
    pub fn state_mut<T: Default + Send + 'static>(&mut self) -> &mut T {
        self.bridge_state
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(T::default()))
            .downcast_mut::<T>()
            .expect("bridge state TypeId mismatch")
    }

    /// Borrows the kernel [`ProcessHandle`] alongside mutable access to a bridge's store-local
    /// session state.
    pub fn split_mut<T: Default + Send + 'static>(&mut self) -> (&ProcessHandle, &mut T) {
        let state = self
            .bridge_state
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(T::default()))
            .downcast_mut::<T>()
            .expect("bridge state TypeId mismatch");
        (&self.process, state)
    }
}

/// A pluggable WIT interface bridge (lives in its own crate, projected via `HasData`).
pub trait Interface: Send + Sync {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()>;
}

struct NativeSignedRuntime {
    engine: Arc<Engine>,
    linker: Linker<WasmProcess>,
    memory: Arc<SignedCodeMemory>,
    loader: Arc<dyn SignedCodeLoader>,
    engine_key: String,
}

/// Compiles Wasm components and runs them as `waos-kernel` processes.
pub struct Runner {
    engine: Arc<Engine>,
    linker: Linker<WasmProcess>,
    code_cache: Option<CodeCache>,
    native_signed: Option<NativeSignedRuntime>,
}

#[derive(Default)]
pub struct RunnerBuilder {
    interfaces: Vec<Box<dyn Interface>>,
    code_cache_dir: Option<PathBuf>,
    signed_code_loader: Option<Arc<dyn SignedCodeLoader>>,
}

impl RunnerBuilder {
    pub fn interface(mut self, interface: impl Interface + 'static) -> Self {
        self.interfaces.push(Box::new(interface));
        self
    }

    /// Enables an on-disk mmap AOT code cache rooted at `dir`.
    pub fn with_code_cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.code_cache_dir = Some(dir.into());
        self
    }

    /// Enables platform-signed native AOT execution via `loader` (used on physical iOS devices
    /// to run native AArch64 machine code from signed `.dylib`s while falling back to Pulley
    /// whenever no signing certificate is configured).
    pub fn with_signed_code_loader(mut self, loader: Arc<dyn SignedCodeLoader>) -> Self {
        self.signed_code_loader = Some(loader);
        self
    }

    pub fn build(self) -> wasmtime::Result<Runner> {
        #[cfg_attr(
            not(all(target_os = "ios", not(target_abi = "sim"))),
            allow(unused_mut)
        )]
        let mut config = base_config();
        // Physical iOS devices enforce W^X without signed executable dylibs; use Pulley64 as the
        // always-available fallback engine alongside optional on-device signed native execution.
        #[cfg(all(target_os = "ios", not(target_abi = "sim")))]
        {
            config.target("pulley64")?;
            config.signals_based_traps(false);
            config.macos_use_mach_ports(false);
        }
        let engine = Arc::new(Engine::new(&config)?);
        let mut linker = Linker::new(&engine);
        for interface in &self.interfaces {
            interface.add_to_linker(&mut linker)?;
        }

        let mut ticked_engines = vec![Arc::downgrade(&engine)];
        let native_signed = match self.signed_code_loader {
            Some(loader) => {
                let memory = Arc::new(SignedCodeMemory::new());
                let mut native_config = base_config();
                native_config.signals_based_traps(true);
                #[cfg(target_os = "ios")]
                native_config.macos_use_mach_ports(false);
                // Avoid O(N^2) Apple unwinder teardown and OS unwind registration on signed
                // `__TEXT` code; Windows requires native unwind info for SEH.
                native_config.native_unwind_info(cfg!(windows));
                native_config.with_custom_code_memory(Some(memory.clone()));
                let native_engine = Arc::new(Engine::new(&native_config)?);
                let mut native_linker = Linker::new(&native_engine);
                for interface in &self.interfaces {
                    interface.add_to_linker(&mut native_linker)?;
                }
                let engine_key = cache::engine_prefix(&native_engine);
                ticked_engines.push(Arc::downgrade(&native_engine));
                Some(NativeSignedRuntime {
                    engine: native_engine,
                    linker: native_linker,
                    memory,
                    loader,
                    engine_key,
                })
            }
            None => None,
        };

        spawn_epoch_ticker(ticked_engines);
        let code_cache = self.code_cache_dir.map(CodeCache::new);
        Ok(Runner {
            engine,
            linker,
            code_cache,
            native_signed,
        })
    }
}

fn base_config() -> Config {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.wasm_component_model_threading(true);
    config.concurrency_support(true);
    config.epoch_interruption(true);
    // iOS grants only a few GiB of virtual address space per process, so avoid Wasmtime's
    // default 4 GiB static reservation per linear memory.
    #[cfg(target_os = "ios")]
    {
        config.memory_reservation(0);
        config.memory_reservation_for_growth(256 << 20);
    }
    config
}

impl Runner {
    pub fn builder() -> RunnerBuilder {
        RunnerBuilder::default()
    }

    /// Returns a tag identifying the active execution mode (non-zero when signed native execution
    /// is available, changing whenever signing credentials are added or rotated) so upper-layer
    /// program caches automatically upgrade from interpreter to native on next launch.
    pub fn execution_tag(&self) -> u64 {
        self.native_signed
            .as_ref()
            .map_or(0, |native| native.loader.availability_tag())
    }

    pub fn compile(&self, bytes: &[u8]) -> Result<Program, CompileError> {
        if let Some(native) = &self.native_signed
            && native.loader.availability_tag() != 0
        {
            let content_key = cache::content_key(bytes);
            match native
                .loader
                .load_or_sign(&native.engine_key, &content_key, &mut || {
                    native
                        .engine
                        .precompile_component(bytes)
                        .map_err(|e| format!("{e:#}"))
                }) {
                Ok(code) => {
                    match signed_code::deserialize_in_place(&native.engine, &native.memory, code) {
                        Ok(component) => {
                            let run_interface = run_interface(&native.engine, &component)
                                .ok_or(CompileError::NoRun)?;
                            let linked = native
                                .linker
                                .instantiate_pre(&component)
                                .map_err(|e| CompileError::Unlinked(format!("{e:#}")))?;
                            tracing::info!(
                                content_key,
                                bytes = code.len(),
                                "loaded signed native component"
                            );
                            return Ok(Program {
                                linked,
                                run_interface: Arc::from(run_interface),
                            });
                        }
                        Err(err) => {
                            tracing::warn!(
                                content_key,
                                "failed to deserialize signed native code, falling back to default engine: {err:#}"
                            );
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        content_key,
                        "signed native code load failed, falling back to default engine: {err}"
                    );
                }
            }
        }

        let component = match &self.code_cache {
            Some(cache) => cache.load_or_compile(&self.engine, bytes),
            None => Component::new(&self.engine, bytes),
        }
        .map_err(|e| CompileError::NotAComponent(format!("{e:#}")))?;
        let run_interface = run_interface(&self.engine, &component).ok_or(CompileError::NoRun)?;
        let linked = self
            .linker
            .instantiate_pre(&component)
            .map_err(|e| CompileError::Unlinked(format!("{e:#}")))?;
        Ok(Program {
            linked,
            run_interface: Arc::from(run_interface),
        })
    }

    /// Starts `program` inside `process`, pausing execution at 0% CPU whenever its `Job` is
    /// suspended via [`JobHandle::set_suspended`](waos_kernel::JobHandle::set_suspended).
    pub fn start(&self, process: &ProcessHandle, program: &Program) -> Result<(), StartError> {
        let suspend = process.job().suspend_token();
        process.start(suspend.watch_future(run(program.clone(), process.clone())))
    }
}

fn spawn_epoch_ticker(engines: Vec<Weak<Engine>>) {
    let spawned = thread::Builder::new()
        .name("waos-wasm-epoch".to_owned())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(100));
                let mut any_alive = false;
                for weak in &engines {
                    if let Some(engine) = weak.upgrade() {
                        engine.increment_epoch();
                        any_alive = true;
                    }
                }
                if !any_alive {
                    return;
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("failed to spawn Wasm epoch ticker thread: {err}");
    }
}

#[derive(Clone)]
pub struct Program {
    linked: InstancePre<WasmProcess>,
    run_interface: Arc<str>,
}

/// Sentinel trap error returned by `wasi:cli/exit` so `Runner` maps it to `ExitStatus::Exited`.
#[derive(Clone, Copy, Debug)]
pub struct ProcessExit(pub i64);

impl fmt::Display for ProcessExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "process exited with code {}", self.0)
    }
}

impl std::error::Error for ProcessExit {}

async fn run(program: Program, process: ProcessHandle) -> Result<i64, String> {
    let mut store = Store::new(program.linked.engine(), WasmProcess::new(process));
    store.set_epoch_deadline(1);
    store.epoch_deadline_async_yield_and_update(1);
    let instance = program
        .linked
        .instantiate_async(&mut store)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let run = run_function(&mut store, instance, &program.run_interface)?;
    let ran = store
        .run_concurrent(async |accessor| run.call_concurrent(accessor, ()).await)
        .await;
    match ran {
        Ok(Ok((Ok(()),))) => Ok(0),
        Ok(Ok((Err(()),))) => Ok(1),
        Ok(Err(error)) | Err(error) => {
            if let Some(exit) = error.downcast_ref::<ProcessExit>() {
                Ok(exit.0)
            } else {
                Err(format!("{error:#}"))
            }
        }
    }
}

fn run_interface(engine: &Engine, component: &Component) -> Option<String> {
    let exports = component.component_type();
    exports
        .exports(engine)
        .map(|(name, _)| name)
        .find(|name| name.starts_with("wasi:cli/run@0.3."))
        .map(str::to_owned)
}

type RunFunction = TypedFunc<(), (Result<(), ()>,)>;

fn run_function(
    store: &mut Store<WasmProcess>,
    instance: Instance,
    interface: &str,
) -> Result<RunFunction, String> {
    let no_run = || "component exports no WASI 0.3 run".to_owned();
    let interface = instance
        .get_export_index(&mut *store, None, interface)
        .ok_or_else(no_run)?;
    let function = instance
        .get_export_index(&mut *store, Some(&interface), "run")
        .ok_or_else(no_run)?;
    instance
        .get_typed_func(&mut *store, function)
        .map_err(|e| format!("invalid WASI run signature: {e:#}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileError {
    NotAComponent(String),
    NoRun,
    Unlinked(String),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompileError::NotAComponent(reason) => write!(f, "not a component: {reason}"),
            CompileError::NoRun => f.write_str("component exports no WASI 0.3 run"),
            CompileError::Unlinked(reason) => write!(f, "unlinked imports: {reason}"),
        }
    }
}

impl std::error::Error for CompileError {}
