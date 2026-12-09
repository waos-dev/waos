//! Decoupled WebAssembly component runner.
//!
//! This crate knows nothing about WASI filesystem, clocks, sockets, or GUI.
//! Individual WIT bridges live in separate crates and attach via `Interface::add_to_linker`
//! using Wasmtime's `HasData` projection over `ProcessContext`.
//!
//! Every capability a process holds lives in `Process.handles()` (single handle table).
//! `ProcessContext` is simply a thin newtype around `Process` for Wasmtime's `Store`.

use std::fmt;
use std::sync::Arc;

use waos_kernel::{Handle, HandleError, Process, StartError};
use wasmtime::component::{Component, Instance, InstancePre, Linker, Resource, TypedFunc};
use wasmtime::{Config, Engine, Store};

/// A pluggable WIT interface bridge (lives in its own crate, projected via `HasData`).
pub trait Interface: Send + Sync {
    fn add_to_linker(&self, linker: &mut Linker<ProcessContext>) -> wasmtime::Result<()>;
}

/// Compiles Wasm components and runs them as `waos-kernel` processes.
pub struct Runner {
    engine: Engine,
    linker: Linker<ProcessContext>,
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

    /// Starts `program` inside `process` (which already owns its capabilities and env).
    pub fn start(&self, process: &Process, program: &Program) -> Result<(), StartError> {
        let context = ProcessContext(process.clone());
        process.start(run(program.clone(), context))
    }
}

#[derive(Clone)]
pub struct Program {
    linked: InstancePre<ProcessContext>,
    run_interface: Arc<str>,
}

/// Per-process runtime context stored in Wasmtime's `Store<ProcessContext>`.
/// External WIT bridge crates project `&mut ProcessContext` into their own local view type via
/// `wasmtime::component::HasData`.
pub struct ProcessContext(Process);

impl ProcessContext {
    pub fn process(&self) -> &Process {
        &self.0
    }

    /// Resolves a WIT resource handle to its canonical capability object in `HandleTable`.
    pub fn object<T: ?Sized + Send + Sync + 'static>(
        &self,
        resource: &Resource<Arc<T>>,
    ) -> Result<Arc<T>, HandleError> {
        self.0.handles().get(handle_of(resource))
    }

    /// Registers a runtime capability object in `HandleTable` and returns an owned resource.
    pub fn add<T: ?Sized + Send + Sync + 'static>(
        &self,
        object: Arc<T>,
    ) -> Result<Resource<Arc<T>>, HandleError> {
        let handle = self.0.handles().add(object)?;
        Ok(Resource::new_own(handle.raw()))
    }

    /// Closes the handle behind a dropped WIT resource.
    pub fn close<T: 'static>(&self, resource: Resource<T>) -> Result<(), HandleError> {
        self.0.handles().close(handle_of(&resource))
    }

    /// Looks up the capability bound at exact `path` in `Process::namespace()`.
    pub fn capability<T: ?Sized + Send + Sync + 'static>(&self, path: &str) -> Option<Arc<T>> {
        self.0.capability(path)
    }

    /// Returns all capabilities bound under `prefix` (e.g. `"/fs"`) in grant order.
    pub fn capabilities_under<T: ?Sized + Send + Sync + 'static>(
        &self,
        prefix: &str,
    ) -> Vec<(String, Arc<T>)> {
        self.0.capabilities_under(prefix)
    }

    pub fn args(&self) -> &[String] {
        self.0.args()
    }

    pub fn env_vars(&self) -> &[(String, String)] {
        self.0.env_vars()
    }
}

fn handle_of<T: 'static>(resource: &Resource<T>) -> Handle {
    Handle::from_raw(resource.rep())
}

async fn run(program: Program, context: ProcessContext) -> Result<i64, String> {
    let mut store = Store::new(program.linked.engine(), context);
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
        Ok(Err(error)) | Err(error) => Err(format!("{error:#}")),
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
    store: &mut Store<ProcessContext>,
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
