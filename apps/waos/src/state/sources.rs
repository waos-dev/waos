//! Reactive `Entity<SourcesState>` driving the Packages & Sources UI over WaOS's
//! [`PackageManager`] capability and [`AppManager`].

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::watch;
use waft::Context;
use waos_boot::AppManager;
use waos_cap_packages::{InstallProgress, PackageManager};

use crate::logic::sources::{FetchedSource, SourceStatus, StoreModel, project_store};

/// Thin reactive UI entity delegating all source persistence, index fetching, and SHA-256
/// verified installation to the OS [`PackageManager`] capability.
pub struct SourcesState {
    packages: Arc<dyn PackageManager>,
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
    open: bool,
    loaded_once: bool,
    fetched: Vec<FetchedSource>,
    remote_icons: HashMap<String, Arc<[u8]>>,
    installing: HashMap<String, Option<InstallProgress>>,
    error: Option<String>,
}

impl SourcesState {
    pub fn new(
        packages: Arc<dyn PackageManager>,
        manager: Arc<AppManager>,
        runtime: tokio::runtime::Handle,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut app_changes = manager.subscribe_changes();
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            while app_changes.changed().await.is_ok() {
                app_cx.update(|app| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(app, |_, cx| cx.notify());
                    }
                });
            }
        });

        // Also react to package-manager mutations initiated outside this UI (e.g. a future
        // sandboxed guest CLI with `packages.manage`).
        let mut pm_changes = packages.subscribe_changes();
        let refresh_mgr = manager.clone();
        runtime.spawn(async move {
            while pm_changes.changed().await.is_ok() {
                let _ = refresh_mgr.refresh_packages().await;
            }
        });

        Self {
            packages,
            manager,
            runtime,
            open: false,
            loaded_once: false,
            fetched: Vec::new(),
            remote_icons: HashMap::new(),
            installing: HashMap::new(),
            error: None,
        }
    }

    pub fn model(&self) -> StoreModel {
        let installed = self.manager.installed_packages();
        let installed_icons: HashMap<String, Arc<[u8]>> = self
            .manager
            .apps()
            .into_iter()
            .filter_map(|a| a.icon_bytes.map(|b| (a.entry.id, b)))
            .collect();
        project_store(
            self.open,
            &self.fetched,
            &installed,
            &installed_icons,
            &self.remote_icons,
            &self.installing,
            self.error.clone(),
        )
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        self.error = None;
        cx.notify();
        if !self.loaded_once {
            self.refresh_all(cx);
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    pub fn add_source(&mut self, raw_spec: String, cx: &mut Context<Self>) {
        let spec = raw_spec.trim().to_owned();
        if spec.is_empty() {
            return;
        }
        self.error = None;
        let packages = self.packages.clone();
        let spec_task = spec.clone();
        let join = self.runtime.spawn(async move {
            packages
                .add_source(&spec_task)
                .await
                .map_err(|e| e.to_string())
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("add source task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| match outcome {
                        Ok(_) => {
                            if let Some(existing) =
                                state.fetched.iter_mut().find(|s| s.spec == spec)
                            {
                                existing.status = SourceStatus::Loading;
                            } else {
                                state.fetched.push(FetchedSource {
                                    spec: spec.clone(),
                                    status: SourceStatus::Loading,
                                    packages: Vec::new(),
                                });
                            }
                            state.loaded_once = true;
                            cx.notify();
                            state.spawn_fetch_source(spec, cx);
                        }
                        Err(err) => {
                            state.error = Some(err);
                            cx.notify();
                        }
                    });
                }
            });
        });
    }

    pub fn remove_source(&mut self, spec: &str, cx: &mut Context<Self>) {
        let spec_owned = spec.to_owned();
        let packages = self.packages.clone();
        let spec_task = spec_owned.clone();
        let join = self.runtime.spawn(async move {
            packages
                .remove_source(&spec_task)
                .await
                .map_err(|e| e.to_string())
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("remove source task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| match outcome {
                        Ok(_) => {
                            state.fetched.retain(|s| s.spec != spec_owned);
                            state.error = None;
                            cx.notify();
                        }
                        Err(err) => {
                            state.error = Some(err);
                            cx.notify();
                        }
                    });
                }
            });
        });
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        self.loaded_once = true;
        self.error = None;

        let manager = self.manager.clone();
        let packages = self.packages.clone();
        let join = self.runtime.spawn(async move {
            let _ = manager.refresh_packages().await;
            packages.list_sources().await.map_err(|e| e.to_string())
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("refresh task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| match outcome {
                        Ok(specs) => {
                            state.fetched = specs
                                .iter()
                                .map(|spec| FetchedSource {
                                    spec: spec.clone(),
                                    status: SourceStatus::Loading,
                                    packages: Vec::new(),
                                })
                                .collect();
                            cx.notify();
                            for spec in specs {
                                state.spawn_fetch_source(spec, cx);
                            }
                        }
                        Err(err) => {
                            state.error = Some(err);
                            cx.notify();
                        }
                    });
                }
            });
        });
    }

    pub fn install_package(&mut self, pkg_id: String, cx: &mut Context<Self>) {
        if self.installing.contains_key(&pkg_id) {
            return;
        }
        let source_override = self.source_for_package(&pkg_id);
        self.installing
            .insert(pkg_id.clone(), Some(InstallProgress::Resolving));
        self.error = None;
        cx.notify();

        let (progress_tx, mut progress_rx) = watch::channel(InstallProgress::Resolving);
        let on_progress = Arc::new(move |update: InstallProgress| {
            let _ = progress_tx.send(update);
        });

        let weak_progress = cx.weak_entity();
        let pkg_id_progress = pkg_id.clone();
        cx.spawn(async move |app_cx| {
            while progress_rx.changed().await.is_ok() {
                let latest = *progress_rx.borrow();
                app_cx.update(|app| {
                    if let Some(entity) = weak_progress.upgrade() {
                        entity.update(app, |state, cx| {
                            if let Some(slot) = state.installing.get_mut(&pkg_id_progress)
                                && *slot != Some(latest)
                            {
                                *slot = Some(latest);
                                cx.notify();
                            }
                        });
                    }
                });
            }
        });

        let manager = self.manager.clone();
        let id_task = pkg_id.clone();
        let join = self.runtime.spawn(async move {
            manager
                .install_from_source_with_progress(
                    &id_task,
                    source_override.as_deref(),
                    on_progress,
                )
                .await
                .map(|_| ())
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("install task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| {
                        state.installing.remove(&pkg_id);
                        if let Err(err) = outcome {
                            state.error = Some(format!("Couldn’t install `{pkg_id}`: {err}"));
                        }
                        cx.notify();
                    });
                }
            });
        });
    }

    pub fn uninstall_package(&mut self, pkg_id: String, cx: &mut Context<Self>) {
        if self.installing.contains_key(&pkg_id) {
            return;
        }
        self.installing.insert(pkg_id.clone(), None);
        self.error = None;
        cx.notify();

        let manager = self.manager.clone();
        let id_task = pkg_id.clone();
        let join = self
            .runtime
            .spawn(async move { manager.uninstall_package_by_id(&id_task).await.map(|_| ()) });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("uninstall task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| {
                        state.installing.remove(&pkg_id);
                        if let Err(err) = outcome {
                            state.error = Some(format!("Couldn’t remove `{pkg_id}`: {err}"));
                        }
                        cx.notify();
                    });
                }
            });
        });
    }

    fn source_for_package(&self, pkg_id: &str) -> Option<String> {
        self.fetched
            .iter()
            .find(|src| src.packages.iter().any(|p| p.id == pkg_id))
            .map(|src| src.spec.clone())
    }

    fn spawn_fetch_source(&self, spec: String, cx: &mut Context<Self>) {
        let packages = self.packages.clone();
        let spec_task = spec.clone();
        let join = self.runtime.spawn(async move {
            let index = packages
                .fetch_source(&spec_task)
                .await
                .map_err(|e| e.to_string())?;
            let mut icons: Vec<(String, Arc<[u8]>)> = Vec::new();
            for pkg in &index.packages {
                if let Some(icon_ref) = &pkg.icon
                    && let Ok(bytes) = packages.fetch_source_asset(&spec_task, icon_ref).await
                {
                    icons.push((pkg.id.clone(), Arc::<[u8]>::from(bytes)));
                }
            }
            Ok::<_, String>((index, icons))
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let result = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("fetch task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| {
                        if let Some(entry) = state.fetched.iter_mut().find(|s| s.spec == spec) {
                            match result {
                                Ok((index, icons)) => {
                                    entry.status = SourceStatus::Ready {
                                        package_count: index.packages.len(),
                                    };
                                    entry.packages = index.packages;
                                    for (id, bytes) in icons {
                                        state.remote_icons.insert(id, bytes);
                                    }
                                }
                                Err(err) => {
                                    entry.status = SourceStatus::Error(err);
                                    entry.packages.clear();
                                }
                            }
                            cx.notify();
                        }
                    });
                }
            });
        });
    }
}
