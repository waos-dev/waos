//! Runner-agnostic process spawning capability.
//!
//! Zero dependency on WebAssembly or any specific runner:
//! - `Executable`: anything that can start a `waos_kernel::ProcessHandle` (Wasm, native Rust, remote).
//! - `ProgramResolver`: resolves a program URL (`scheme://path`) into an `Arc<dyn Executable>`.
//! - `SchemeResolver` / `MapResolver`: composable resolvers aligned with Fuchsia's URL scheme model.
//! - `Spawner` / `LocalSpawner`: creates a child `JobHandle` under the parent's `JobHandle`, creates a
//!   `ProcessHandle` with the explicitly provided `ProcessEnv`, and starts the resolved `Executable`.

mod resolver;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{JobError, JobHandle, Namespace, ProcessEnv, ProcessHandle, StartError};

pub use resolver::{InMemoryResolver, ProgramResolver, SchemeResolver};

/// Permission capability identifier for spawning child processes (`/svc/process.spawn`).
pub const CAP_PROCESS_SPAWN: &str = "process.spawn";

/// `CapabilityProvider` that grants a `Spawner` at `/svc/process.spawn`.
pub struct SpawnerProvider {
    spawner: Arc<dyn Spawner>,
}

impl SpawnerProvider {
    pub fn new(spawner: Arc<dyn Spawner>) -> Self {
        Self { spawner }
    }
}

#[async_trait]
impl CapabilityProvider for SpawnerProvider {
    fn capability(&self) -> &str {
        CAP_PROCESS_SPAWN
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        Ok(Grant::new().bind(
            Namespace::service_path(CAP_PROCESS_SPAWN),
            self.spawner.clone(),
        ))
    }
}

/// An executable program that can be started inside a `waos_kernel::ProcessHandle`.
pub trait Executable: Send + Sync + 'static {
    /// Canonical unforgeable identity of the resolved program (e.g. `manifest.id` for `pkg://`
    /// executables). When `Some`, `spawn_executable` stamps it onto the child's `ProcessEnv` so a
    /// parent process can never spoof its child's permission identity via `name`.
    fn identity(&self) -> Option<&str> {
        None
    }

    /// Optional hook to enrich the child's `ProcessEnv` before creation (e.g. mounting `/pkg`).
    fn prepare_env(&self, env: ProcessEnv) -> ProcessEnv {
        env
    }

    fn start(&self, process: &ProcessHandle) -> Result<(), StartError>;
}

type NativeEntry = dyn Fn(ProcessHandle) -> Pin<Box<dyn Future<Output = Result<i64, String>> + Send>>
    + Send
    + Sync;

/// An `Executable` backed by a native Rust async function.
pub struct NativeExecutable(Arc<NativeEntry>);

impl NativeExecutable {
    pub fn new<F, Fut>(entry: F) -> Self
    where
        F: Fn(ProcessHandle) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<i64, String>> + Send + 'static,
    {
        Self(Arc::new(move |proc| Box::pin(entry(proc))))
    }
}

impl Executable for NativeExecutable {
    fn start(&self, process: &ProcessHandle) -> Result<(), StartError> {
        let fut = (self.0)(process.clone());
        process.start(fut)
    }
}

/// Capability trait for spawning child processes in a dedicated child `JobHandle`.
#[async_trait]
pub trait Spawner: Send + Sync + 'static {
    async fn spawn(
        &self,
        parent_job: &JobHandle,
        url: &str,
        name: &str,
        env: ProcessEnv,
    ) -> Result<ProcessHandle, SpawnError>;
}

/// Default `Spawner` backed by a `ProgramResolver`.
pub struct LocalSpawner {
    resolver: Arc<dyn ProgramResolver>,
}

impl LocalSpawner {
    pub fn new(resolver: Arc<dyn ProgramResolver>) -> Self {
        Self { resolver }
    }
}

/// Spawns an already-resolved `Executable` in a dedicated child `JobHandle` under `parent_job`.
/// Callers can terminate the entire child tree via `process.job().kill()`.
pub fn spawn_executable(
    parent_job: &JobHandle,
    executable: &dyn Executable,
    name: &str,
    env: ProcessEnv,
) -> Result<ProcessHandle, SpawnError> {
    let mut env = executable.prepare_env(env);
    if let Some(identity) = executable.identity() {
        env = env.with_identity(identity);
    }
    let child_job = parent_job.create_child().map_err(SpawnError::Job)?;
    let process = child_job
        .create_process(name, env)
        .map_err(SpawnError::Job)?;
    if let Err(err) = executable.start(&process) {
        let _ = child_job.kill();
        return Err(SpawnError::Start(err));
    }
    Ok(process)
}

#[async_trait]
impl Spawner for LocalSpawner {
    async fn spawn(
        &self,
        parent_job: &JobHandle,
        url: &str,
        name: &str,
        env: ProcessEnv,
    ) -> Result<ProcessHandle, SpawnError> {
        let executable = self.resolver.resolve(url).await?;
        spawn_executable(parent_job, executable.as_ref(), name, env)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpawnError {
    InvalidUrl(String),
    NotFound(String),
    Job(JobError),
    Start(StartError),
    Other(String),
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpawnError::InvalidUrl(url) => write!(f, "invalid program URL: {url}"),
            SpawnError::NotFound(url) => write!(f, "program not found: {url}"),
            SpawnError::Job(e) => write!(f, "{e}"),
            SpawnError::Start(e) => write!(f, "failed to start process: {e}"),
            SpawnError::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SpawnError {}
