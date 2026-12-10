//! Native WaOS kernel WIT bridge (`waos:kernel/{handles,namespace,pipe,process}`).
//!
//! Exposes a process's own `Namespace`, kernel `pipe()`, and explicit `HandleId`-based child
//! `spawn` without depending on any `wasi:*` interface.

use std::sync::Arc;

use waos_cap_spawn::{CAP_PROCESS_SPAWN, Executable, Spawner};
use waos_kernel::{
    ByteReader, ByteWriter, ExitStatus as KernelExitStatus, HandleId, Namespace, ProcessEnv,
    ProcessHandle, StartError, pipe as kernel_pipe,
};
use waos_runner_wasm::{Interface, Program, Runner, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker, Resource};

const DEFAULT_PIPE_CAPACITY: usize = 32;
const MAX_PIPE_READ: usize = 1024 * 1024;

/// Registers a `Spawner` capability at `/svc/process.spawn`.
pub fn with_spawner(env: ProcessEnv, spawner: Arc<dyn Spawner>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_PROCESS_SPAWN), spawner)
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
    fn start(&self, process: &ProcessHandle) -> Result<(), StartError> {
        self.runner.start(process, &self.program)
    }
}

/// Marker type for opaque `waos:kernel/handles.handle` resources (whose `rep()` IS `HandleId(u32)`).
pub struct HandleRep;

pub type ChildObject = Arc<ProcessHandle>;
pub type ReaderObject = Arc<dyn ByteReader>;
pub type WriterObject = Arc<dyn ByteWriter>;

pub struct KernelHost;

impl HasData for KernelHost {
    type Data<'a> = KernelView<'a>;
}

pub struct KernelView<'a>(pub &'a mut ProcessHandle);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:kernel-host;
            world host {
                import waos:kernel/handles@0.1.0;
                import waos:kernel/namespace@0.1.0;
                import waos:kernel/pipe@0.1.0;
                import waos:kernel/process@0.1.0;
            }
        ",
        path: ["wit/waos-kernel"],
        imports: {
            default: trappable,
        },
        with: {
            "waos:kernel/handles.handle": super::HandleRep,
            "waos:kernel/pipe.reader": super::ReaderObject,
            "waos:kernel/pipe.writer": super::WriterObject,
            "waos:kernel/process.child": super::ChildObject,
        },
    });
}

use bindings::waos::kernel::{handles, namespace, pipe, process};
use process::{ExitStatus, SpawnConfig};

pub struct KernelBridge;

impl Interface for KernelBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fn view(wp: &mut WasmProcess) -> KernelView<'_> {
            KernelView(wp.process_mut())
        }
        handles::add_to_linker::<_, KernelHost>(linker, view)?;
        namespace::add_to_linker::<_, KernelHost>(linker, view)?;
        pipe::add_to_linker::<_, KernelHost>(linker, view)?;
        process::add_to_linker::<_, KernelHost>(linker, view)
    }
}

impl handles::Host for KernelView<'_> {}

impl handles::HostHandle for KernelView<'_> {
    fn drop(&mut self, handle: Resource<HandleRep>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(handle.rep()))?;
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

impl pipe::Host for KernelView<'_> {
    fn create_pipe(
        &mut self,
    ) -> wasmtime::Result<(Resource<WriterObject>, Resource<ReaderObject>)> {
        let (writer, reader) = kernel_pipe(DEFAULT_PIPE_CAPACITY);
        let writer: Arc<dyn ByteWriter> = writer;
        let reader: Arc<dyn ByteReader> = reader;
        let w = self.0.handles().add(writer)?;
        let r = self.0.handles().add(reader)?;
        Ok((Resource::new_own(w.raw()), Resource::new_own(r.raw())))
    }
}

impl pipe::HostReader for KernelView<'_> {
    fn to_handle(
        &mut self,
        reader: Resource<ReaderObject>,
    ) -> wasmtime::Result<Resource<HandleRep>> {
        duplicate_as_cap_handle(self.0, HandleId::from_raw(reader.rep()))
    }

    fn drop(&mut self, reader: Resource<ReaderObject>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(reader.rep()))?;
        Ok(())
    }
}

impl<T: Send + 'static> pipe::HostReaderWithStore<T> for KernelHost {
    async fn read(
        accessor: &Accessor<T, Self>,
        reader: Resource<ReaderObject>,
        max_bytes: u64,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        let cap = usize::try_from(max_bytes)
            .unwrap_or(MAX_PIPE_READ)
            .min(MAX_PIPE_READ);
        let id = HandleId::from_raw(reader.rep());
        let reader =
            accessor.with(|mut access| access.get().0.handles().get::<dyn ByteReader>(id))?;
        Ok(reader.read_chunk(cap).await.map_err(|e| e.to_string()))
    }
}

impl pipe::HostWriter for KernelView<'_> {
    fn to_handle(
        &mut self,
        writer: Resource<WriterObject>,
    ) -> wasmtime::Result<Resource<HandleRep>> {
        duplicate_as_cap_handle(self.0, HandleId::from_raw(writer.rep()))
    }

    fn drop(&mut self, writer: Resource<WriterObject>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(writer.rep()))?;
        Ok(())
    }
}

impl<T: Send + 'static> pipe::HostWriterWithStore<T> for KernelHost {
    async fn write(
        accessor: &Accessor<T, Self>,
        writer: Resource<WriterObject>,
        data: Vec<u8>,
    ) -> wasmtime::Result<Result<(), String>> {
        let id = HandleId::from_raw(writer.rep());
        let writer =
            accessor.with(|mut access| access.get().0.handles().get::<dyn ByteWriter>(id))?;
        Ok(writer.write_chunk(data).await.map_err(|e| e.to_string()))
    }
}

impl process::Host for KernelView<'_> {}

impl process::HostChild for KernelView<'_> {
    fn kill(&mut self, child: Resource<ChildObject>) -> wasmtime::Result<()> {
        let spawned = self
            .0
            .handles()
            .get::<ProcessHandle>(HandleId::from_raw(child.rep()))?;
        let _ = spawned.job().kill();
        Ok(())
    }

    fn drop(&mut self, child: Resource<ChildObject>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(child.rep()))?;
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

        let id = accessor.with(|mut access| access.get().0.handles().add(spawned))?;
        Ok(Ok(Resource::new_own(id.raw())))
    }
}

impl<T: Send + 'static> process::HostChildWithStore<T> for KernelHost {
    async fn wait(
        accessor: &Accessor<T, Self>,
        child: Resource<ChildObject>,
    ) -> wasmtime::Result<ExitStatus> {
        let id = HandleId::from_raw(child.rep());
        let spawned =
            accessor.with(|mut access| access.get().0.handles().get::<ProcessHandle>(id))?;
        Ok(to_exit_status(spawned.wait().await))
    }
}

fn duplicate_as_cap_handle(
    process: &ProcessHandle,
    orig: HandleId,
) -> wasmtime::Result<Resource<HandleRep>> {
    let object = process.handles().clone_object(orig)?;
    let dup = process.handles().add(object)?;
    Ok(Resource::new_own(dup.raw()))
}

fn prepare_spawn(
    parent: &ProcessHandle,
    config: SpawnConfig,
) -> Result<(Arc<dyn Spawner>, waos_kernel::JobHandle, String, ProcessEnv), String> {
    let spawner = parent
        .namespace()
        .get::<dyn Spawner>(&Namespace::service_path(CAP_PROCESS_SPAWN))
        .ok_or_else(|| "process was not granted a spawner capability".to_owned())?;

    let mut env = ProcessEnv::new();
    for (target_path, handle) in config.namespace {
        let object = parent
            .handles()
            .clone_object(HandleId::from_raw(handle.rep()))
            .map_err(|e| format!("invalid handle for `{target_path}`: {e}"))?;
        env = env.bind(target_path, object);
    }
    for arg in config.args {
        env = env.arg(arg);
    }
    for (k, v) in config.env {
        env = env.env_var(k, v);
    }
    Ok((spawner, parent.job(), config.name, env))
}

fn to_exit_status(status: KernelExitStatus) -> ExitStatus {
    match status {
        KernelExitStatus::Exited(code) => ExitStatus::Exited(code),
        KernelExitStatus::Killed => ExitStatus::Killed,
        KernelExitStatus::Crashed(reason) => ExitStatus::Crashed(reason),
    }
}
