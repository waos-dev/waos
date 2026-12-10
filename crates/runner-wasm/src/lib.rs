//! Decoupled WebAssembly component runner.
//!
//! Stores [`WasmProcess`] (a kernel [`ProcessHandle`] plus store-local per-bridge session state)
//! in Wasmtime's `Store<WasmProcess>` and `Linker<WasmProcess>`. Individual WIT bridges live in
//! separate crates and project `&mut WasmProcess` into their own local view struct via Wasmtime's
//! `HasData`.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use waos_kernel::{HandleError, HandleId, ProcessHandle, StartError};
use wasmtime::component::{Component, Instance, InstancePre, Linker, Resource, TypedFunc};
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

/// Extension helpers bridging Wasmtime `Resource` handles to `ProcessHandle::handles()`.
pub trait ProcessResources {
    fn resource_get<T: ?Sized + Send + Sync + 'static>(
        &self,
        resource: &Resource<Arc<T>>,
    ) -> Result<Arc<T>, HandleError>;

    fn resource_add<T: ?Sized + Send + Sync + 'static>(
        &self,
        object: Arc<T>,
    ) -> Result<Resource<Arc<T>>, HandleError>;

    fn resource_close<T: 'static>(&self, resource: Resource<T>) -> Result<(), HandleError>;
}

impl ProcessResources for ProcessHandle {
    fn resource_get<T: ?Sized + Send + Sync + 'static>(
        &self,
        resource: &Resource<Arc<T>>,
    ) -> Result<Arc<T>, HandleError> {
        self.handles().get(HandleId::from_raw(resource.rep()))
    }

    fn resource_add<T: ?Sized + Send + Sync + 'static>(
        &self,
        object: Arc<T>,
    ) -> Result<Resource<Arc<T>>, HandleError> {
        let handle = self.handles().add(object)?;
        Ok(Resource::new_own(handle.raw()))
    }

    fn resource_close<T: 'static>(&self, resource: Resource<T>) -> Result<(), HandleError> {
        self.handles().close(HandleId::from_raw(resource.rep()))
    }
}

impl ProcessResources for WasmProcess {
    fn resource_get<T: ?Sized + Send + Sync + 'static>(
        &self,
        resource: &Resource<Arc<T>>,
    ) -> Result<Arc<T>, HandleError> {
        self.process.resource_get(resource)
    }

    fn resource_add<T: ?Sized + Send + Sync + 'static>(
        &self,
        object: Arc<T>,
    ) -> Result<Resource<Arc<T>>, HandleError> {
        self.process.resource_add(object)
    }

    fn resource_close<T: 'static>(&self, resource: Resource<T>) -> Result<(), HandleError> {
        self.process.resource_close(resource)
    }
}

/// Compiles Wasm components and runs them as `waos-kernel` processes.
pub struct Runner {
    engine: Engine,
    linker: Linker<WasmProcess>,
}

#[derive(Default)]
pub struct RunnerBuilder {
    interfaces: Vec<Box<dyn Interface>>,
}

impl RunnerBuilder {
    pub fn interface(mut self, interface: impl Interface + 'static) -> Self {
        self.interfaces.push(Box::new(interface));
        self
    }

    pub fn build(self) -> wasmtime::Result<Runner> {
        let mut config = Config::new();
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        let engine = Engine::new(&config)?;
        let mut linker = Linker::new(&engine);
        for interface in &self.interfaces {
            interface.add_to_linker(&mut linker)?;
        }
        Ok(Runner { engine, linker })
    }
}

impl Runner {
    pub fn builder() -> RunnerBuilder {
        RunnerBuilder::default()
    }

    pub fn compile(&self, bytes: &[u8]) -> Result<Program, CompileError> {
        let component = Component::new(&self.engine, bytes)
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

    /// Starts `program` inside `process` (which already owns its handles, namespace, and env).
    pub fn start(&self, process: &ProcessHandle, program: &Program) -> Result<(), StartError> {
        process.start(run(program.clone(), process.clone()))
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
