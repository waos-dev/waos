//! Reactive `Entity<SourcesState>` driving the Packages & Sources UI over WaOS's
//! [`PackageManager`] capability and [`AppManager`].
//!
//! Stale-while-revalidate: the catalog and remote icons hydrate from [`SourceCache`] when the
//! entity is made, and a refresh marks sources `Loading` without clearing their packages, so the
//! Store never shows an empty screen while it revalidates.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::watch;
use tokio::task::JoinSet;
use waft::Context;
use waos_boot::AppManager;
use waos_cap_packages::{InstallProgress, PackageManager, SourceIndex};

use crate::logic::launch::default_state_root;
use crate::logic::sources::{
    FetchedSource, IconRequest, SourceCache, SourceStatus, StoreModel, catalog_is_fresh,
    icon_requests, project_store, revalidating_sources,
};

/// Directory under the state root holding the Store's [`SourceCache`].
const STORE_CACHE_DIR: &str = "store-cache";
/// Most icon downloads in flight per source.
const ICON_FETCH_CONCURRENCY: usize = 6;

/// Thin reactive UI entity delegating all source persistence, index fetching, and SHA-256
/// verified installation to the OS [`PackageManager`] capability.
pub struct SourcesState {
    packages: Arc<dyn PackageManager>,
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
    cache: Arc<SourceCache>,
    catalog_writes: watch::Sender<Vec<FetchedSource>>,
    last_refresh: Option<Instant>,
    fetched: Vec<FetchedSource>,
    remote_icons: HashMap<String, Arc<[u8]>>,
    installing: HashMap<String, Option<InstallProgress>>,
    error: Option<String>,
}

impl SourcesState {
    /// Caches under `<default state root>/store-cache`.
    pub fn new(
        packages: Arc<dyn PackageManager>,
        manager: Arc<AppManager>,
        runtime: tokio::runtime::Handle,
        cx: &mut Context<Self>,
    ) -> Self {
        let cache_dir = default_state_root().join(STORE_CACHE_DIR);
        Self::with_cache_dir(packages, manager, runtime, cache_dir, cx)
    }

    /// Hydrates the catalog and remote icons from `cache_dir` before returning.
    pub fn with_cache_dir(
        packages: Arc<dyn PackageManager>,
        manager: Arc<AppManager>,
        runtime: tokio::runtime::Handle,
        cache_dir: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        notify_on_app_changes(&manager, cx);
        refresh_apps_on_package_changes(&packages, &manager, &runtime);

        let cache = Arc::new(SourceCache::new(cache_dir));
        let fetched = cache.load_catalog();
        let remote_icons = cache.load_icons(&fetched);
        let catalog_writes = spawn_catalog_writer(&runtime, cache.clone());

        Self {
            packages,
            manager,
            runtime,
            cache,
            catalog_writes,
            last_refresh: None,
            fetched,
            remote_icons,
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
            &self.fetched,
            &installed,
            &installed_icons,
            &self.remote_icons,
            &self.installing,
            self.error.clone(),
        )
    }

    /// Revalidates the shown catalog unless a refresh started within `CATALOG_FRESH_FOR`.
    pub fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        if !catalog_is_fresh(self.last_refresh, Instant::now()) {
            self.refresh_all(cx);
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
                            state.persist_catalog();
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

    /// Re-reads the configured sources and refetches each; packages already shown stay on
    /// screen until their source's fresh index replaces them.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        self.last_refresh = Some(Instant::now());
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
                            let previous = std::mem::take(&mut state.fetched);
                            state.fetched = revalidating_sources(previous, &specs);
                            state.persist_catalog();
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
            packages
                .fetch_source(&spec_task)
                .await
                .map_err(|e| e.to_string())
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let outcome = match join.await {
                Ok(res) => res,
                Err(err) => Err(format!("fetch task failed: {err}")),
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| {
                        state.apply_fetched_index(&spec, outcome, cx)
                    });
                }
            });
        });
    }

    /// A failed fetch keeps the source's stale packages and reports `SourceStatus::Error`.
    fn apply_fetched_index(
        &mut self,
        spec: &str,
        outcome: Result<SourceIndex, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.fetched.iter_mut().find(|s| s.spec == spec) else {
            return;
        };
        match outcome {
            Ok(index) => {
                entry.status = SourceStatus::Ready {
                    package_count: index.packages.len(),
                };
                entry.packages = index.packages;
                let requests = icon_requests(&entry.packages);
                self.persist_catalog();
                self.spawn_fetch_icons(spec.to_owned(), requests, cx);
            }
            Err(err) => entry.status = SourceStatus::Error(err),
        }
        cx.notify();
    }

    fn spawn_fetch_icons(&self, spec: String, requests: Vec<IconRequest>, cx: &mut Context<Self>) {
        if requests.is_empty() {
            return;
        }
        let join = self.runtime.spawn(fetch_icons(
            self.packages.clone(),
            self.cache.clone(),
            spec,
            requests,
        ));
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            let Ok(icons) = join.await else {
                return;
            };
            app_cx.update(|app| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(app, |state, cx| state.apply_icons(icons, cx));
                }
            });
        });
    }

    /// Notifies only when an icon's bytes differ from the one shown.
    fn apply_icons(&mut self, icons: Vec<(String, Arc<[u8]>)>, cx: &mut Context<Self>) {
        let mut changed = false;
        for (pkg_id, bytes) in icons {
            if self.remote_icons.get(&pkg_id) != Some(&bytes) {
                self.remote_icons.insert(pkg_id, bytes);
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn persist_catalog(&self) {
        // `Err` only once the writer task is gone (runtime shut down); nothing is left to save.
        let _ = self.catalog_writes.send(self.fetched.clone());
    }
}

fn notify_on_app_changes(manager: &AppManager, cx: &mut Context<SourcesState>) {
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
}

/// Reacts to package-manager mutations made outside this UI (e.g. a sandboxed guest CLI with
/// `packages.manage`).
fn refresh_apps_on_package_changes(
    packages: &Arc<dyn PackageManager>,
    manager: &Arc<AppManager>,
    runtime: &tokio::runtime::Handle,
) {
    let mut pm_changes = packages.subscribe_changes();
    let manager = manager.clone();
    runtime.spawn(async move {
        while pm_changes.changed().await.is_ok() {
            let _ = manager.refresh_packages().await;
        }
    });
}

/// Spawns the only writer of the cached catalog: it saves the latest snapshot sent, so saves
/// never land out of order and a burst of snapshots coalesces into one write.
fn spawn_catalog_writer(
    runtime: &tokio::runtime::Handle,
    cache: Arc<SourceCache>,
) -> watch::Sender<Vec<FetchedSource>> {
    let (snapshots, mut latest) = watch::channel(Vec::new());
    runtime.spawn(async move {
        while latest.changed().await.is_ok() {
            let snapshot = latest.borrow_and_update().clone();
            let cache = cache.clone();
            let saved = tokio::task::spawn_blocking(move || cache.save_catalog(&snapshot)).await;
            if let Ok(Err(err)) = saved {
                tracing::warn!("store cache: saving catalog failed: {err}");
            }
        }
    });
    snapshots
}

/// Resolves each icon, at most `ICON_FETCH_CONCURRENCY` at a time; an icon that fails to
/// download is left out.
async fn fetch_icons(
    packages: Arc<dyn PackageManager>,
    cache: Arc<SourceCache>,
    spec: String,
    requests: Vec<IconRequest>,
) -> Vec<(String, Arc<[u8]>)> {
    let spec: Arc<str> = spec.into();
    let mut pending = requests.into_iter();
    let mut running = JoinSet::new();
    let mut icons = Vec::new();
    for request in pending.by_ref().take(ICON_FETCH_CONCURRENCY) {
        running.spawn(resolve_icon(
            packages.clone(),
            cache.clone(),
            spec.clone(),
            request,
        ));
    }
    while let Some(joined) = running.join_next().await {
        if let Ok(Some(icon)) = joined {
            icons.push(icon);
        }
        if let Some(request) = pending.next() {
            running.spawn(resolve_icon(
                packages.clone(),
                cache.clone(),
                spec.clone(),
                request,
            ));
        }
    }
    icons
}

/// Reads the icon from the disk cache, or downloads and caches it.
async fn resolve_icon(
    packages: Arc<dyn PackageManager>,
    cache: Arc<SourceCache>,
    spec: Arc<str>,
    request: IconRequest,
) -> Option<(String, Arc<[u8]>)> {
    if let Some(bytes) = cache.load_icon(&request) {
        return Some((request.pkg_id, bytes));
    }
    let bytes = packages
        .fetch_source_asset(&spec, &request.icon_ref)
        .await
        .ok()?;
    if let Err(err) = cache.save_icon(&request, &bytes) {
        tracing::warn!(
            "store cache: saving icon of `{}` failed: {err}",
            request.pkg_id
        );
    }
    Some((request.pkg_id, Arc::from(bytes)))
}
