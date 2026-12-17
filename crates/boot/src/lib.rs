//! System boot assembly:
//! - `System` / `SystemBuilder` / `LaunchSpec`: single entry point for assembling host
//!   capabilities and launching `.wasm` or `pkg://` targets.
//! - `wasm_runner()`: single owner of the built-in WIT bridge set linked into WaOS's Wasm runner.
//! - `WasmPackageRunner` & `package_resolver()`: connects `waos-cap-packages` to `waos-runner-wasm`
//!   so `capabilities/packages` stays completely free of Wasmtime dependencies.

mod app;
mod logs;
mod manager;
mod system;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use waos_bridge_waos_audio::AudioBridge;
use waos_bridge_waos_clipboard::ClipboardBridge;
use waos_bridge_waos_data_transfer::DataTransferBridge;
use waos_bridge_waos_file_picker::FilePickerBridge;
use waos_bridge_waos_file_watcher::FileWatcherBridge;
use waos_bridge_waos_fonts::FontsBridge;
use waos_bridge_waos_gpu::GpuBridge;
use waos_bridge_waos_kernel::{KernelBridge, WasmExecutable};
use waos_bridge_waos_lifecycle::LifecycleBridge;
use waos_bridge_waos_opener::OpenerBridge;
use waos_bridge_waos_packages::PackagesBridge;
use waos_bridge_waos_permissions::PermissionsBridge;
use waos_bridge_waos_system::SystemBridge;
use waos_bridge_waos_terminal::TerminalBridge;
use waos_bridge_waos_views::ViewsBridge;
use waos_bridge_wasi_cli::CliBridge;
use waos_bridge_wasi_clocks::ClocksBridge;
use waos_bridge_wasi_fs::FilesystemBridge;
use waos_bridge_wasi_http::HttpBridge;
use waos_bridge_wasi_random::RandomBridge;
use waos_bridge_wasi_sockets::SocketsBridge;
use waos_cap_files::{Node, OpenOptions};
use waos_cap_packages::{ComponentSpec, Package, PackageResolver, PackageRunner, PackageStore};
use waos_cap_spawn::{Executable, SpawnError};
pub use waos_runner_wasm::SignedCodeLoader;
use waos_runner_wasm::{Program, Runner};

pub use app::{AppContainer, AppLaunch, AppSession, AppStorage, JsonMountStore, MountReopener};
pub use logs::{DEFAULT_APP_LOG_CAPACITY, LogRegistry};
pub use manager::{
    AppCatalog, AppEntry, AppManager, AppRunState, AppSource, AppStatus, CatalogStore,
    JsonCatalogStore,
};
pub use system::{LaunchSpec, Stdio, System, SystemBuilder};

/// Builds the standard WaOS Wasm `Runner` with all built-in bridges registered.
pub fn wasm_runner() -> wasmtime::Result<Runner> {
    wasm_runner_with_cache(None)
}

/// Builds the standard WaOS Wasm `Runner`, optionally backed by an on-disk mmap AOT code cache.
pub fn wasm_runner_with_cache(cache_dir: Option<PathBuf>) -> wasmtime::Result<Runner> {
    wasm_runner_with_options(cache_dir, None)
}

/// Builds the standard WaOS Wasm `Runner` with optional on-disk AOT cache and signed-code loader.
pub fn wasm_runner_with_options(
    cache_dir: Option<PathBuf>,
    signed_code_loader: Option<Arc<dyn SignedCodeLoader>>,
) -> wasmtime::Result<Runner> {
    let mut builder = Runner::builder()
        .interface(KernelBridge)
        .interface(AudioBridge)
        .interface(DataTransferBridge)
        .interface(ClipboardBridge)
        .interface(FilePickerBridge)
        .interface(FileWatcherBridge)
        .interface(FontsBridge)
        .interface(GpuBridge)
        .interface(LifecycleBridge)
        .interface(OpenerBridge)
        .interface(PackagesBridge)
        .interface(PermissionsBridge)
        .interface(SystemBridge)
        .interface(TerminalBridge)
        .interface(ViewsBridge)
        .interface(FilesystemBridge)
        .interface(HttpBridge)
        .interface(CliBridge)
        .interface(ClocksBridge)
        .interface(RandomBridge)
        .interface(SocketsBridge);
    if let Some(dir) = cache_dir {
        builder = builder.with_code_cache(dir);
    }
    if let Some(loader) = signed_code_loader {
        builder = builder.with_signed_code_loader(loader);
    }
    builder.build()
}

/// Builds a `PackageResolver` wired with the standard `"wasm"` `PackageRunner`.
pub fn package_resolver(store: Arc<dyn PackageStore>, runner: Arc<Runner>) -> PackageResolver {
    PackageResolver::new(store).with_runner("wasm", Arc::new(WasmPackageRunner::new(runner)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProgramFingerprint {
    version: Option<String>,
    size: u64,
    modified: Option<SystemTime>,
    file_identity: (u64, u64),
    execution_tag: u64,
}

/// `PackageRunner` that loads `.wasm` component entries from a package's root directory and
/// caches compiled `Program`s keyed by `(package_id, entry)`, validated against the package
/// version and entry file metadata so upgrades or rebuilds never run stale cached code.
pub struct WasmPackageRunner {
    runner: Arc<Runner>,
    cache: Mutex<HashMap<(String, String), (ProgramFingerprint, Program)>>,
}

impl WasmPackageRunner {
    pub fn new(runner: Arc<Runner>) -> Self {
        Self {
            runner,
            cache: Mutex::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl PackageRunner for WasmPackageRunner {
    async fn load(
        &self,
        package: &Package,
        component: &ComponentSpec,
    ) -> Result<Arc<dyn Executable>, SpawnError> {
        let meta = package
            .root
            .stat(&component.entry, true)
            .await
            .map_err(|e| SpawnError::Other(format!("failed to stat `{}`: {e}", component.entry)))?;
        let fingerprint = ProgramFingerprint {
            version: package.manifest.version.clone(),
            size: meta.size,
            modified: meta.modified,
            file_identity: meta.identity,
            execution_tag: self.runner.execution_tag(),
        };
        let key = (package.manifest.id.clone(), component.entry.clone());
        if let Some((cached_fp, cached_program)) = self
            .cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
            && cached_fp == fingerprint
        {
            return Ok(Arc::new(WasmExecutable::new(
                self.runner.clone(),
                cached_program,
            )));
        }

        let bytes = read_entry_bytes(package, &component.entry).await?;
        let program = self.runner.compile(&bytes).map_err(|e| {
            SpawnError::Other(format!("failed to compile `{}`: {e}", component.entry))
        })?;

        self.cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, (fingerprint, program.clone()));

        Ok(Arc::new(WasmExecutable::new(self.runner.clone(), program)))
    }
}

async fn read_entry_bytes(package: &Package, entry: &str) -> Result<Vec<u8>, SpawnError> {
    let opts = OpenOptions {
        read: true,
        ..Default::default()
    };
    let Node::File(file) = package
        .root
        .open(entry, opts)
        .await
        .map_err(|e| SpawnError::Other(format!("failed to open entry `{entry}`: {e}")))?
    else {
        return Err(SpawnError::Other(format!("entry `{entry}` is not a file")));
    };

    let mut all = Vec::new();
    let mut offset = 0u64;
    loop {
        let chunk = file
            .read(offset, 256 * 1024)
            .await
            .map_err(|e| SpawnError::Other(format!("failed to read `{entry}`: {e}")))?;
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        all.extend_from_slice(&chunk);
    }
    Ok(all)
}
