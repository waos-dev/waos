//! Thin capability assembly and policy layer (Fuchsia component_manager's role without
//! in-process IPC).
//!
//! Responsibilities:
//! - Owns `Kernel` + `Runner` (with pluggable WIT bridges registered).
//! - Assembles each app's `ProcessEnv` from explicit grants (mounts with rights + per-mount
//!   `RevokeGate`, services, args/env).
//! - Gives the host/UI an `AppInstance` handle to revoke individual mounts, revoke all
//!   capabilities of an app, or kill its entire `Job` tree.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use waos_bridge_wasi_cli::CliBridge;
use waos_bridge_wasi_fs::FilesystemBridge;
use waos_files::{DirCap, DirRights, Directory, FsNodeCap};
use waos_kernel::{ExitStatus, Job, Kernel, Killed, Object, Process, RevokeGate, StartError};
use waos_runner_wasm::{CompileError, Interface, ProcessEnv, Program, Runner};

/// Declarative mount grant for an app instance.
pub struct MountGrant {
    pub path: String,
    pub directory: Arc<dyn Directory>,
    pub rights: DirRights,
}

/// Declarative launch specification for an app (assembled from manifest + user policy).
pub struct AppSpec {
    pub name: String,
    pub mounts: Vec<MountGrant>,
    pub services: HashMap<String, Object>,
    pub args: Vec<String>,
    pub env_vars: Vec<(String, String)>,
}

impl AppSpec {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            mounts: Vec::new(),
            services: HashMap::new(),
            args: Vec::new(),
            env_vars: Vec::new(),
        }
    }

    pub fn mount(
        mut self,
        path: impl Into<String>,
        directory: Arc<dyn Directory>,
        rights: DirRights,
    ) -> Self {
        self.mounts.push(MountGrant {
            path: path.into(),
            directory,
            rights,
        });
        self
    }

    pub fn service(mut self, name: impl Into<String>, object: impl Into<Object>) -> Self {
        self.services.insert(name.into(), object.into());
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

/// Live control handle for a running app instance.
pub struct AppInstance {
    job: Job,
    process: Process,
    app_gate: RevokeGate,
    mount_gates: HashMap<String, RevokeGate>,
}

impl AppInstance {
    pub fn job(&self) -> &Job {
        &self.job
    }

    pub fn process(&self) -> &Process {
        &self.process
    }

    /// Immediately revokes a single mount (and every subdir/file opened from it).
    pub fn revoke_mount(&self, path: &str) -> bool {
        if let Some(gate) = self.mount_gates.get(path) {
            gate.revoke();
            true
        } else {
            false
        }
    }

    /// Immediately revokes every capability granted to this app instance.
    pub fn revoke_all(&self) {
        self.app_gate.revoke();
    }

    /// Kills the app's job (cascading to any child jobs/processes) and revokes all capabilities.
    pub fn kill(&self) {
        self.app_gate.revoke();
        self.job.kill();
    }

    pub async fn wait(&self) -> ExitStatus {
        self.process.wait().await
    }
}

/// Top-level WaOS runtime composing `Kernel`, `Runner`, and pluggable WIT bridges.
pub struct Runtime {
    kernel: Kernel,
    runner: Runner,
}

impl Runtime {
    /// Creates a runtime with the default built-in bridges (`FilesystemBridge` + `CliBridge`).
    pub fn new(handle: tokio::runtime::Handle) -> wasmtime::Result<Self> {
        let runner = Runner::builder()
            .interface(FilesystemBridge)
            .interface(CliBridge)
            .build()?;
        Ok(Self {
            kernel: Kernel::new(handle),
            runner,
        })
    }

    /// Creates a runtime with a custom set of bridges.
    pub fn with_interfaces(
        handle: tokio::runtime::Handle,
        interfaces: Vec<Box<dyn Interface>>,
    ) -> wasmtime::Result<Self> {
        let mut builder = Runner::builder();
        for iface in interfaces {
            builder = builder.interface(BoxedInterface(iface));
        }
        Ok(Self {
            kernel: Kernel::new(handle),
            runner: builder.build()?,
        })
    }

    pub fn kernel(&self) -> &Kernel {
        &self.kernel
    }

    pub fn compile(&self, wasm_bytes: &[u8]) -> Result<Program, CompileError> {
        self.runner.compile(wasm_bytes)
    }

    /// Launches a Wasm app under its own `Job` with per-mount revocable capabilities.
    pub fn launch(&self, program: &Program, spec: AppSpec) -> Result<AppInstance, LaunchError> {
        let job = self.kernel.root_job().create_child()?;
        let process = job.create_process(&spec.name)?;
        let app_gate = RevokeGate::new();
        let (env, mount_gates) = assemble_env(spec, &app_gate);

        self.runner.start(&process, program, env)?;
        Ok(AppInstance {
            job,
            process,
            app_gate,
            mount_gates,
        })
    }
}

fn assemble_env(spec: AppSpec, app_gate: &RevokeGate) -> (ProcessEnv, HashMap<String, RevokeGate>) {
    let mut mount_gates = HashMap::with_capacity(spec.mounts.len());
    let mut env = ProcessEnv::new();

    for mount in spec.mounts {
        let gate = app_gate.child();
        let cap = DirCap::new(mount.directory, mount.rights, gate.token());
        mount_gates.insert(mount.path.clone(), gate);
        env = env.mount(mount.path, Arc::new(FsNodeCap::Dir(cap)));
    }
    for (name, obj) in spec.services {
        env = env.service(name, obj);
    }
    env.args = spec.args;
    env.env_vars = spec.env_vars;
    (env, mount_gates)
}

struct BoxedInterface(Box<dyn Interface>);

impl Interface for BoxedInterface {
    fn add_to_linker(
        &self,
        linker: &mut wasmtime::component::Linker<waos_runner_wasm::HostContext>,
    ) -> wasmtime::Result<()> {
        self.0.add_to_linker(linker)
    }
}

#[derive(Debug)]
pub enum LaunchError {
    JobKilled(Killed),
    Start(StartError),
}

impl From<Killed> for LaunchError {
    fn from(e: Killed) -> Self {
        LaunchError::JobKilled(e)
    }
}

impl From<StartError> for LaunchError {
    fn from(e: StartError) -> Self {
        LaunchError::Start(e)
    }
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LaunchError::JobKilled(e) => write!(f, "{e}"),
            LaunchError::Start(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LaunchError {}
