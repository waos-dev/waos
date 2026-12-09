//! Native WaOS kernel WIT bridge (`waos:kernel/{handles,namespace,process}`).
//!
//! Exposes a process's own `Namespace` and explicit `Handle`-based child `spawn` without
//! depending on any `wasi:*` interface.

use std::sync::Arc;

use waos_cap_spawn::{Executable, SpawnedProcess, Spawner};
use waos_kernel::{ExitStatus as KernelExitStatus, Handle, Process, ProcessEnv, StartError};
use waos_runner_wasm::{Interface, ProcessResources, Program, Runner};
use wasmtime::component::{Accessor, HasData, Linker, Resource};

const SPAWNER_PATH: &str = "/svc/kernel.spawner";

/// Registers a `Spawner` capability at `/svc/kernel.spawner`.
pub fn with_spawner(env: ProcessEnv, spawner: Arc<dyn Spawner>) -> ProcessEnv {
    env.bind(SPAWNER_PATH, spawner)
}

/// Bridges a compiled Wasm `Program` + `Runner` into the runner-agnostic `Executable` trait.
pub struct WasmExecutable {
    runner: Arc<Runner>,
    program: Program,
}

impl WasmExecutable {
    pub fn new(runner: Arc<Runner>, program: Program) -> Self {
        Self { runner, program }
    }
}

impl Executable for WasmExecutable {
    fn start(&self, process: &Process) -> Result<(), StartError> {
        self.runner.start(process, &self.program)
    }
}

/// Marker type for opaque `waos:kernel/handles.handle` resources (whose `rep()` IS `Handle(u32)`).
pub struct HandleRep;

/// Resource representation for `waos:kernel/process.child`.
pub type ChildObject = Arc<SpawnedProcess>;

pub struct KernelHost;

impl HasData for KernelHost {
    type Data<'a> = KernelView<'a>;
}

pub struct KernelView<'a>(pub &'a mut Process);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:kernel-host;
            world host {
                import waos:kernel/handles@0.1.0;
                import waos:kernel/namespace@0.1.0;
                import waos:kernel/process@0.1.0;
            }
        ",
        path: ["wit/waos-kernel"],
        imports: {
            default: trappable,
        },
        with: {
            "waos:kernel/handles.handle": super::HandleRep,
            "waos:kernel/process.child": super::ChildObject,
        },
    });
}

use bindings::waos::kernel::{handles, namespace, process};
use process::{ExitStatus, SpawnConfig};

pub struct KernelBridge;

impl Interface for KernelBridge {
    fn add_to_linker(&self, linker: &mut Linker<Process>) -> wasmtime::Result<()> {
        handles::add_to_linker::<Process, KernelHost>(linker, |proc| KernelView(proc))?;
        namespace::add_to_linker::<Process, KernelHost>(linker, |proc| KernelView(proc))?;
        process::add_to_linker::<Process, KernelHost>(linker, |proc| KernelView(proc))
    }
}

impl handles::Host for KernelView<'_> {}

impl handles::HostHandle for KernelView<'_> {
    fn drop(&mut self, handle: Resource<HandleRep>) -> wasmtime::Result<()> {
        self.0.handles().close(Handle::from_raw(handle.rep()))?;
        Ok(())
    }
}

impl namespace::Host for KernelView<'_> {
    fn list_paths(&mut self) -> wasmtime::Result<Vec<String>> {
        Ok(self.0.namespace().paths())
    }

    fn get_handle(&mut self, path: String) -> wasmtime::Result<Option<Resource<HandleRep>>> {
        let Some(orig) = self.0.namespace().handle(&path) else {
            return Ok(None);
        };
        let Ok(object) = self.0.handles().clone_object(orig) else {
            return Ok(None);
        };
        let dup = self.0.handles().add(object)?;
        Ok(Some(Resource::new_own(dup.raw())))
    }
}

impl process::Host for KernelView<'_> {}

impl process::HostChild for KernelView<'_> {
    fn kill(&mut self, child: Resource<ChildObject>) -> wasmtime::Result<()> {
        let spawned = self.0.resource_get(&child)?;
        spawned.kill();
        Ok(())
    }

    fn drop(&mut self, child: Resource<ChildObject>) -> wasmtime::Result<()> {
        self.0.resource_close(child)?;
        Ok(())
    }
}

impl<T: Send + 'static> process::HostWithStore<T> for KernelHost {
    async fn spawn(
        accessor: &Accessor<T, Self>,
        url: String,
        config: SpawnConfig,
    ) -> wasmtime::Result<Result<Resource<ChildObject>, String>> {
        let prepared = accessor.with(|mut access| prepare_spawn(access.get().0, config));
        let (spawner, parent_job, name, child_env) = match prepared {
            Ok(parts) => parts,
            Err(msg) => return Ok(Err(msg)),
        };

        let spawned = match spawner.spawn(&parent_job, &url, &name, child_env).await {
            Ok(child) => Arc::new(child),
            Err(err) => return Ok(Err(err.to_string())),
        };

        let resource = accessor.with(|mut access| access.get().0.resource_add(spawned))?;
        Ok(Ok(resource))
    }
}

impl<T: Send + 'static> process::HostChildWithStore<T> for KernelHost {
    async fn wait(
        accessor: &Accessor<T, Self>,
        child: Resource<ChildObject>,
    ) -> wasmtime::Result<ExitStatus> {
        let spawned = accessor.with(|mut access| access.get().0.resource_get(&child))?;
        Ok(to_exit_status(spawned.wait().await))
    }
}

fn prepare_spawn(
    parent: &Process,
    config: SpawnConfig,
) -> Result<(Arc<dyn Spawner>, waos_kernel::Job, String, ProcessEnv), String> {
    let spawner = parent
        .namespace()
        .get::<dyn Spawner>(SPAWNER_PATH)
        .ok_or_else(|| "process was not granted a spawner capability".to_owned())?;

    let mut env = ProcessEnv::new();
    for (target_path, handle) in config.namespace {
        let object = parent
            .handles()
            .clone_object(Handle::from_raw(handle.rep()))
            .map_err(|e| format!("invalid handle for `{target_path}`: {e}"))?;
        env = env.bind(target_path, object);
    }
    for arg in config.args {
        env = env.arg(arg);
    }
    for (k, v) in config.env {
        env = env.env_var(k, v);
    }
    Ok((spawner, parent.job().clone(), config.name, env))
}

fn to_exit_status(status: KernelExitStatus) -> ExitStatus {
    match status {
        KernelExitStatus::Exited(code) => ExitStatus::Exited(code),
        KernelExitStatus::Killed => ExitStatus::Killed,
        KernelExitStatus::Crashed(reason) => ExitStatus::Crashed(reason),
    }
}
