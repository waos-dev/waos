//! Reactive `Entity<LauncherState>` bridging `waos_boot::AppManager`, `tokio`, and Waft's
//! native file dialogs.

use std::collections::HashSet;
use std::sync::Arc;

use waft::{Context, FileType, OpenOptions, PickedFile, ViewId};
use waos_boot::{AppEntry, AppManager};

use crate::logic::launcher::{LauncherModel, project_launcher};

/// Waft entity owning the live Launcher state and driving `AppManager` actions.
pub struct LauncherState {
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
    launching: HashSet<String>,
    error: Option<String>,
}

impl LauncherState {
    /// Creates `LauncherState` and subscribes to `manager.subscribe_changes()` so any catalog or
    /// process-exit change automatically notifies reading widgets.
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
        project_launcher(&apps, &self.launching, self.error.as_deref())
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    pub fn pick_and_add_wasm(&mut self, parent: Option<ViewId>, cx: &mut Context<Self>) {
        let platform = cx.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            self.error = Some("File dialogs are not supported on this platform".to_owned());
            cx.notify();
            return;
        };
        let manager = self.manager.clone();
        let options = OpenOptions {
            confirm_label: Some("Add".to_owned()),
            types: vec![FileType {
                label: "WebAssembly Component".to_owned(),
                extensions: vec!["wasm".to_owned()],
                mime_types: vec!["application/wasm".to_owned()],
            }],
            ..OpenOptions::default()
        };
        let fut = dialogs.open_file(parent, options);
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let result = match fut.await {
                Ok(Some(PickedFile::Path(path))) => {
                    manager.register(AppEntry::from_wasm_path(path))
                }
                Ok(Some(PickedFile::Handle(_) | PickedFile::Stream(_))) => {
                    Err("Only local filesystem .wasm paths are supported right now".to_owned())
                }
                Ok(None) => Ok(()),
                Err(err) => Err(format!("Failed to pick file: {err}")),
            };
            if let Err(err) = result {
                app_cx.update(|app| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(app, |state, cx| {
                            state.error = Some(err);
                            cx.notify();
                        });
                    }
                });
            }
        });
    }

    pub fn launch_or_focus(&mut self, app_id: String, cx: &mut Context<Self>) {
        let manager = self.manager.clone();
        if !manager.is_running(&app_id) {
            self.launching.insert(app_id.clone());
            self.error = None;
            cx.notify();
        }

        let id_task = app_id.clone();
        let join = self
            .runtime
            .spawn(async move { manager.focus_or_launch(&id_task).await });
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
                            state.error = Some(err);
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

    pub fn remove(&mut self, app_id: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.manager.remove(app_id) {
            self.error = Some(err);
            cx.notify();
        }
    }

    pub fn stop_all(&self) {
        self.manager.stop_all();
    }
}
