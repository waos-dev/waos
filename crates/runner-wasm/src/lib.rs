//! Decoupled WebAssembly component runner.
//!
//! This crate intentionally knows nothing about WASI filesystem, clocks, sockets, or GUI.
//! Individual WIT bridges live in separate crates and attach via `Interface::add_to_linker`
//! using Wasmtime's `HasData` projection over `HostContext`.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use waos_kernel::{Handle, HandleError, Object, Process, StartError};
use wasmtime::component::{Component, Instance, InstancePre, Linker, Resource, TypedFunc};
use wasmtime::{Config, Engine, Store};

/// A pluggable WIT interface bridge (lives in its own crate, projected via `HasData`).
pub trait Interface: Send + Sync {
    fn add_to_linker(&self, linker: &mut Linker<HostContext>) -> wasmtime::Result<()>;
}

/// Compiles Wasm components and runs them as `waos-kernel` processes.
pub struct Runner {
    engine: Engine,
    linker: Linker<HostContext>,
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

    /// Starts `program` inside `process` with a structured `ProcessEnv`.
    pub fn start(
        &self,
        process: &Process,
        program: &Program,
        env: ProcessEnv,
    ) -> Result<(), StartError> {
        let mut handoff_handles = HashMap::with_capacity(env.handoff.len());
        for (name, object) in env.handoff {
            let handle = process
                .handles()
                .add(object)
                .map_err(|_| StartError::Ended)?;
            handoff_handles.insert(name, handle);
        }
        let added: Vec<Handle> = handoff_handles.values().copied().collect();

        let context = HostContext {
            process: process.clone(),
            mounts: env.mounts,
            services: env.services,
            handoff: handoff_handles,
            args: env.args,
            env_vars: env.env_vars,
        };

        let started = process.start(run(program.clone(), context));
        if started.is_err() {
            for handle in added {
                let _ = process.handles().close(handle);
            }
        }
        started
    }
}

#[derive(Clone)]
pub struct Program {
    linked: InstancePre<HostContext>,
    run_interface: Arc<str>,
}

/// Structured startup environment for a process:
/// - `mounts`: repeatable named mounts (e.g. `/pkg`, `/data`) queried by filesystem bridges
/// - `services`: repeatable named service capabilities (e.g. `clock`, `network`)
/// - `handoff`: one-shot handles explicitly passed by a parent on `spawn`
/// - `args` / `env_vars`: CLI arguments and environment variables
#[derive(Default)]
pub struct ProcessEnv {
    pub mounts: Vec<(String, Object)>,
    pub services: HashMap<String, Object>,
    pub handoff: HashMap<String, Object>,
    pub args: Vec<String>,
    pub env_vars: Vec<(String, String)>,
}

impl ProcessEnv {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mount(mut self, path: impl Into<String>, object: impl Into<Object>) -> Self {
        self.mounts.push((path.into(), object.into()));
        self
    }

    pub fn service(mut self, name: impl Into<String>, object: impl Into<Object>) -> Self {
        self.services.insert(name.into(), object.into());
        self
    }

    pub fn handoff(mut self, name: impl Into<String>, object: impl Into<Object>) -> Self {
        self.handoff.insert(name.into(), object.into());
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn env_var(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env_vars.push((key.into(), val.into()));
        self
    }
}

/// Per-process host state stored in Wasmtime's `Store<HostContext>`.
/// External WIT bridge crates project `&mut HostContext` into their own local view type via
/// `wasmtime::component::HasData`.
pub struct HostContext {
    process: Process,
    mounts: Vec<(String, Object)>,
    services: HashMap<String, Object>,
    handoff: HashMap<String, Handle>,
    args: Vec<String>,
    env_vars: Vec<(String, String)>,
}

impl HostContext {
    pub fn process(&self) -> &Process {
        &self.process
    }

    /// Resolves a WIT resource handle to its canonical capability object in `HandleTable`.
    pub fn object<T: ?Sized + Send + Sync + 'static>(
        &self,
        resource: &Resource<Arc<T>>,
    ) -> Result<Arc<T>, HandleError> {
        self.process.handles().get(handle_of(resource))
    }

    /// Registers a capability object in the process's `HandleTable` and returns an owned resource.
    pub fn add<T: ?Sized + Send + Sync + 'static>(
        &self,
        object: Arc<T>,
    ) -> Result<Resource<Arc<T>>, HandleError> {
        let handle = self.process.handles().add(object)?;
        Ok(Resource::new_own(handle.raw()))
    }

    /// Closes the handle behind a dropped WIT resource.
    pub fn close<T: 'static>(&self, resource: Resource<T>) -> Result<(), HandleError> {
        self.process.handles().close(handle_of(&resource))
    }

    /// Returns all mounted objects matching type `T` (repeatable, e.g. for WASI `preopens`).
    pub fn mounts_of<T: ?Sized + Send + Sync + 'static>(&self) -> Vec<(String, Arc<T>)> {
        self.mounts
            .iter()
            .filter_map(|(path, obj)| obj.get::<T>().map(|typed| (path.clone(), typed)))
            .collect()
    }

    /// Looks up a named service capability matching type `T` (repeatable).
    pub fn service<T: ?Sized + Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        self.services.get(name)?.get::<T>()
    }

    /// Takes a one-shot handoff handle passed at startup (e.g. from parent `spawn`).
    pub fn take_handoff<T: ?Sized + Send + Sync + 'static>(
        &mut self,
        name: &str,
    ) -> Option<Resource<Arc<T>>> {
        let handle = *self.handoff.get(name)?;
        self.process.handles().get::<T>(handle).ok()?;
        self.handoff.remove(name);
        Some(Resource::new_own(handle.raw()))
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    pub fn env_vars(&self) -> &[(String, String)] {
        &self.env_vars
    }
}

fn handle_of<T: 'static>(resource: &Resource<T>) -> Handle {
    Handle::from_raw(resource.rep())
}

async fn run(program: Program, context: HostContext) -> Result<i64, String> {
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
    store: &mut Store<HostContext>,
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
