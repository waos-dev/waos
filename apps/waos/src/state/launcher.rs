//! Reactive `Entity<LauncherState>` bridging `waos_boot::AppManager`, `tokio`, and Waft's
//! native file dialogs (supporting both `.wapk` packages and `.wasm` components across desktop
//! paths and mobile file handles/streams).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use waft::{Context, FileType, OpenOptions, PickedFile, ViewId};
use waft_embedder::{FileHandle, FileStream};
use waos_boot::{AppEntry, AppManager, AppStatus};
use waos_cap_packages::WAPK_EXTENSION;

use crate::logic::launcher::{LauncherError, LauncherModel, project_launcher};

const MAX_IMPORT_BYTES: usize = 512 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// Waft entity owning the live Launcher state and driving `AppManager` actions.
pub struct LauncherState {
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
    launching: HashSet<String>,
    error: Option<LauncherError>,
}

impl LauncherState {
    /// Creates `LauncherState`, subscribes to `manager.subscribe_changes()`, and kicks off
    /// initial installed-package discovery from `PackageStore`.
    pub fn new(
        manager: Arc<AppManager>,
        runtime: tokio::runtime::Handle,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut changes = manager.subscribe_changes();
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            while changes.changed().await.is_ok() {
                app_cx.update(|app| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(app, |_, cx| cx.notify());
                    }
                });
            }
        });

        let refresh_mgr = manager.clone();
        runtime.spawn(async move {
            if let Err(err) = refresh_mgr.refresh_packages().await {
                tracing::warn!("failed to discover installed packages: {err}");
            }
        });

        Self {
            manager,
            runtime,
            launching: HashSet::new(),
            error: None,
        }
    }

    /// Projects the current `AppManager` snapshot + transient state into a pure UI view model.
    pub fn model(&self) -> LauncherModel {
        let apps = self.manager.apps();
        project_launcher(&apps, &self.launching, self.error.as_ref())
    }

    /// Looks up the full [`AppStatus`] snapshot for an app ID.
    pub fn app_status(&self, app_id: &str) -> Option<AppStatus> {
        self.manager
            .apps()
            .into_iter()
            .find(|a| a.entry.id == app_id)
    }

    /// Looks up cached icon artwork bytes for an app ID (used by permission prompts, tabs & tasks).
    pub fn icon_for(&self, app_id: &str) -> Option<Arc<[u8]>> {
        self.manager
            .apps()
            .into_iter()
            .find(|a| a.entry.id == app_id)
            .and_then(|a| a.icon_bytes)
    }

    /// Looks up the user-facing display name for an app ID.
    pub fn display_name_for(&self, app_id: &str) -> Option<String> {
        self.manager
            .apps()
            .into_iter()
            .find(|a| a.entry.id == app_id)
            .map(|a| a.entry.name)
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    /// Opens the platform file picker for `.wapk` packages or `.wasm` components and registers /
    /// installs the picked file (supporting desktop paths as well as mobile handles and streams).
    pub fn pick_and_add_wasm(&mut self, parent: Option<ViewId>, cx: &mut Context<Self>) {
        let platform = cx.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            self.error = Some(LauncherError::from_raw(
                "Couldn’t Add App",
                "File dialogs are not supported on this platform.",
            ));
            cx.notify();
            return;
        };
        let manager = self.manager.clone();
        let runtime = self.runtime.clone();
        let options = OpenOptions {
            confirm_label: Some("Add".to_owned()),
            types: vec![
                FileType {
                    label: "WaOS App Package".to_owned(),
                    extensions: vec![WAPK_EXTENSION.to_owned()],
                    mime_types: Vec::new(),
                },
                FileType {
                    label: "WebAssembly Component".to_owned(),
                    extensions: vec!["wasm".to_owned()],
                    mime_types: Vec::new(),
                },
            ],
            ..OpenOptions::default()
        };
        let fut = dialogs.open_file(parent, options);
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let result = match fut.await {
                Ok(Some(picked)) => import_picked_app(picked, manager, runtime).await,
                Ok(None) => Ok(()),
                Err(err) => Err(format!("Failed to pick file: {err}")),
            };
            if let Err(err) = result {
                app_cx.update(|app| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(app, |state, cx| {
                            state.error = Some(LauncherError::from_raw("Couldn’t Add App", &err));
                            cx.notify();
                        });
                    }
                });
            }
        });
    }

    pub fn launch_or_focus(&mut self, app_id: String, cx: &mut Context<Self>) {
        if self.launching.contains(&app_id) {
            return;
        }
        let manager = self.manager.clone();
        let display_name = manager
            .apps()
            .into_iter()
            .find(|a| a.entry.id == app_id)
            .map(|a| a.entry.name)
            .unwrap_or_else(|| app_id.clone());
        if !manager.is_running(&app_id) {
            self.launching.insert(app_id.clone());
            self.error = None;
            cx.notify();
        }

        let id_task = app_id.clone();
        let join = self.runtime.spawn(async move {
            if manager.apps().iter().all(|a| a.entry.id != id_task) {
                let _ = manager.refresh_packages().await;
            }
            manager.focus_or_launch(&id_task).await
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(err)) => Err(err),
                Err(err) => Err(format!("launch task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| {
                        state.launching.remove(&app_id);
                        if let Err(err) = outcome {
                            state.error = Some(
                                LauncherError::from_raw(
                                    format!("Unable to Open “{display_name}”"),
                                    &err,
                                )
                                .for_app(app_id, display_name),
                            );
                        }
                        cx.notify();
                    });
                }
            });
        });
    }

    pub fn stop(&mut self, app_id: &str, cx: &mut Context<Self>) {
        if self.manager.stop(app_id) {
            cx.notify();
        }
    }

    pub fn stop_if_unresponsive(&self, app_id: &str, grace: std::time::Duration) {
        self.manager.stop_if_unresponsive(app_id, grace);
    }

    pub fn remove(&mut self, app_id: &str, cx: &mut Context<Self>) {
        let manager = self.manager.clone();
        let id = app_id.to_owned();
        let join = self.runtime.spawn(async move { manager.remove(&id).await });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("remove task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade()
                    && let Err(err) = outcome
                {
                    entity.update(app, |state, cx| {
                        state.error = Some(LauncherError::from_raw("Couldn’t Remove App", &err));
                        cx.notify();
                    });
                }
            });
        });
    }

    pub fn stop_all(&self) {
        self.manager.stop_all();
    }
}

async fn import_picked_app(
    picked: PickedFile,
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
) -> Result<(), String> {
    match picked {
        PickedFile::Path(path) => {
            if is_wapk_name(&path) {
                runtime
                    .spawn(async move { manager.install_wapk_file(&path).await.map(|_| ()) })
                    .await
                    .map_err(|e| format!("install task failed: {e}"))?
            } else {
                manager.register(AppEntry::from_wasm_path(path))
            }
        }
        PickedFile::Handle(handle) => {
            let name = handle.name().to_owned();
            let bytes = read_file_handle(&*handle).await?;
            install_imported_bytes(name, bytes, manager, runtime).await
        }
        PickedFile::Stream(mut stream) => {
            let name = stream.name().to_owned();
            let bytes = read_file_stream(&mut *stream).await?;
            install_imported_bytes(name, bytes, manager, runtime).await
        }
    }
}

async fn install_imported_bytes(
    name: String,
    bytes: Vec<u8>,
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
) -> Result<(), String> {
    runtime
        .spawn(async move {
            if is_wapk_name(Path::new(&name)) {
                manager.install_wapk_bytes(&bytes).await.map(|_| ())
            } else {
                manager
                    .install_bare_wasm_bytes(&name, &bytes)
                    .await
                    .map(|_| ())
            }
        })
        .await
        .map_err(|e| format!("install task failed: {e}"))?
}

fn is_wapk_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(WAPK_EXTENSION))
}

async fn read_file_handle(handle: &dyn FileHandle) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut offset: u64 = 0;
    let mut chunk = vec![0u8; READ_CHUNK_BYTES];
    loop {
        let n = handle
            .read_at(offset, &mut chunk)
            .await
            .map_err(|e| format!("failed to read `{}`: {e}", handle.name()))?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_IMPORT_BYTES {
            return Err(format!("`{}` exceeds maximum import size", handle.name()));
        }
        out.extend_from_slice(&chunk[..n]);
        offset += n as u64;
    }
    Ok(out)
}

async fn read_file_stream(stream: &mut dyn FileStream) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK_BYTES];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| format!("failed to read `{}`: {e}", stream.name()))?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > MAX_IMPORT_BYTES {
            return Err(format!("`{}` exceeds maximum import size", stream.name()));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}
