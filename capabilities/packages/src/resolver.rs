//! `PackageRunner` trait and `PackageResolver` (implements `ProgramResolver` for `pkg://`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{DirHandle, DirRights, Directory, FsHandle};
use waos_cap_spawn::{Executable, ProgramResolver, SpawnError};
use waos_kernel::{ProcessEnv, ProcessHandle, RevokeToken, StartError};

use crate::{ComponentSpec, Package, PackageStore, resolve_installed_package};

const PKG_MOUNT_PATH: &str = "/pkg";

/// Runner-agnostic loader that turns a resolved `(Package, ComponentSpec)` into an `Executable`.
/// Implemented by Wasm runners, native Rust runners, etc.
#[async_trait]
pub trait PackageRunner: Send + Sync + 'static {
    async fn load(
        &self,
        package: &Package,
        component: &ComponentSpec,
    ) -> Result<Arc<dyn Executable>, SpawnError>;
}

/// Resolves `<id>` or `<id>#<component>` targets (mounted under `pkg://` in `SchemeResolver`).
/// Dispatches to the runner named in `ComponentSpec::runner` and automatically mounts the
/// package's own read-only root directory at `/fs/pkg`.
pub struct PackageResolver {
    store: Arc<dyn PackageStore>,
    runners: HashMap<String, Arc<dyn PackageRunner>>,
}

impl PackageResolver {
    pub fn new(store: Arc<dyn PackageStore>) -> Self {
        Self {
            store,
            runners: HashMap::new(),
        }
    }

    pub fn with_runner(mut self, name: impl Into<String>, runner: Arc<dyn PackageRunner>) -> Self {
        self.runners.insert(name.into(), runner);
        self
    }
}

#[async_trait]
impl ProgramResolver for PackageResolver {
    async fn resolve(&self, target: &str) -> Result<Arc<dyn Executable>, SpawnError> {
        let (pkg_id, component_name) = split_target(target);
        let package = resolve_installed_package(&*self.store, pkg_id)
            .await
            .map_err(|e| SpawnError::NotFound(e.to_string()))?;

        let (_, spec) = package
            .manifest
            .select_component(component_name)
            .map_err(|e| SpawnError::NotFound(e.to_string()))?;

        let runner = self.runners.get(&spec.runner).ok_or_else(|| {
            SpawnError::Other(format!("unknown package runner `{}`", spec.runner))
        })?;

        let inner = runner.load(&package, spec).await?;
        Ok(Arc::new(PackageExecutable {
            package_id: package.manifest.id,
            pkg_root: package.root,
            inner,
        }))
    }
}

struct PackageExecutable {
    package_id: String,
    pkg_root: Arc<dyn Directory>,
    inner: Arc<dyn Executable>,
}

impl Executable for PackageExecutable {
    fn identity(&self) -> Option<&str> {
        Some(&self.package_id)
    }

    fn prepare_env(&self, env: ProcessEnv) -> ProcessEnv {
        let pkg_cap = DirHandle::new(
            self.pkg_root.clone(),
            DirRights::READ_ONLY,
            RevokeToken::never(),
        );
        let env = env.bind(PKG_MOUNT_PATH, Arc::new(FsHandle::Dir(pkg_cap)));
        self.inner.prepare_env(env)
    }

    fn start(&self, process: &ProcessHandle) -> Result<(), StartError> {
        self.inner.start(process)
    }
}

fn split_target(target: &str) -> (&str, Option<&str>) {
    match target.split_once('#') {
        Some((id, comp)) if !comp.is_empty() => (id, Some(comp)),
        _ => (target, None),
    }
}
