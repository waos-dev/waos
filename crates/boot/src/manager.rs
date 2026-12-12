//! Platform-agnostic application catalog and lifecycle control plane (`AppCatalog`, `AppManager`).
//!
//! Runs completely in-memory for headless tests or persists entries via [`JsonCatalogStore`]
//! (e.g. `<state_root>/apps.json`) for desktop and mobile shells.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use waos_cap_packages::{PackageManager, PackageManifest, ProgressCallback};
use waos_cap_views::WindowManager;

use crate::{AppLaunch, AppSession, System};

/// Where an [`AppEntry`]'s executable component is loaded from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppSource {
    /// Local `.wasm` component file on the host filesystem.
    LocalWasm { path: PathBuf },
    /// Installed package identifier resolved via `pkg://<id>`.
    Package { id: String },
}

impl AppSource {
    /// Converts this source into the target string accepted by [`System::launch_app`].
    pub fn target_string(&self) -> String {
        match self {
            AppSource::LocalWasm { path } => path.to_string_lossy().into_owned(),
            AppSource::Package { id } => format!("pkg://{id}"),
        }
    }
}

/// Static registration record for one app known to WaOS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub source: AppSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PathBuf>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl AppEntry {
    /// Creates an [`AppEntry`] for a local `.wasm` file with the standard desktop capability set.
    pub fn local_wasm(
        id: impl Into<String>,
        name: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            source: AppSource::LocalWasm { path: path.into() },
            icon: None,
            capabilities: AppLaunch::desktop().capabilities,
        }
    }

    /// Derives an [`AppEntry`] from a `.wasm` path, using its file stem as both ID and display name.
    pub fn from_wasm_path(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("app");
        let id = sanitize_app_id(stem);
        let name = display_name_from_stem(stem);
        Self::local_wasm(id, name, path)
    }

    /// Creates an [`AppEntry`] for a `pkg://` package with the standard desktop capability set.
    pub fn package(
        id: impl Into<String>,
        name: impl Into<String>,
        package_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            source: AppSource::Package {
                id: package_id.into(),
            },
            icon: None,
            capabilities: AppLaunch::desktop().capabilities,
        }
    }

    pub fn with_icon(mut self, icon: impl Into<PathBuf>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn with_capabilities(
        mut self,
        capabilities: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.capabilities = capabilities.into_iter().map(Into::into).collect();
        self
    }
}

fn sanitize_app_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "app".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn display_name_from_stem(stem: &str) -> String {
    stem.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Persistence backend for [`AppCatalog`].
pub trait CatalogStore: Send + Sync + 'static {
    fn load(&self) -> Result<Vec<AppEntry>, String>;
    fn save(&self, entries: &[AppEntry]) -> Result<(), String>;
}

/// JSON-file [`CatalogStore`] writing entries atomically to `path` (e.g. `<state_root>/apps.json`).
pub struct JsonCatalogStore {
    path: PathBuf,
}

impl JsonCatalogStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Serialize, Deserialize)]
struct SerializedCatalog {
    version: u32,
    apps: Vec<AppEntry>,
}

impl CatalogStore for JsonCatalogStore {
    fn load(&self) -> Result<Vec<AppEntry>, String> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(format!(
                    "failed to read catalog {}: {err}",
                    self.path.display()
                ));
            }
        };
        let doc: SerializedCatalog = serde_json::from_slice(&bytes)
            .map_err(|err| format!("failed to parse catalog {}: {err}", self.path.display()))?;
        Ok(doc.apps)
    }

    fn save(&self, entries: &[AppEntry]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create dir {}: {err}", parent.display()))?;
        }
        let doc = SerializedCatalog {
            version: 1,
            apps: entries.to_vec(),
        };
        let bytes = serde_json::to_vec_pretty(&doc)
            .map_err(|err| format!("failed to serialize catalog: {err}"))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)
            .map_err(|err| format!("failed to write {}: {err}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|err| {
            format!(
                "failed to replace {} with {}: {err}",
                self.path.display(),
                tmp.display()
            )
        })
    }
}

/// Thread-safe registry of installed/registered [`AppEntry`] items.
pub struct AppCatalog {
    entries: Mutex<Vec<AppEntry>>,
    store: Option<Arc<dyn CatalogStore>>,
}

impl AppCatalog {
    /// Creates an empty in-memory catalog with no persistence backend.
    pub fn in_memory() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            store: None,
        }
    }

    /// Loads entries from `store` and persists subsequent mutations back to it.
    pub fn with_store(store: Arc<dyn CatalogStore>) -> Result<Self, String> {
        let initial = store.load()?;
        Ok(Self {
            entries: Mutex::new(initial),
            store: Some(store),
        })
    }

    pub fn list(&self) -> Vec<AppEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn get(&self, app_id: &str) -> Option<AppEntry> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|e| e.id == app_id)
            .cloned()
    }

    /// Inserts `entry`, replacing any existing entry with the same `id` in place.
    pub fn register(&self, entry: AppEntry) -> Result<(), String> {
        if entry.id.trim().is_empty() {
            return Err("app id cannot be empty".to_owned());
        }
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let snapshot = {
            let mut next = entries.clone();
            if let Some(slot) = next.iter_mut().find(|e| e.id == entry.id) {
                *slot = entry;
            } else {
                next.push(entry);
            }
            next
        };
        if let Some(store) = &self.store {
            store.save(&snapshot)?;
        }
        *entries = snapshot;
        Ok(())
    }

    /// Removes `app_id`, returning `true` if an entry was removed.
    pub fn remove(&self, app_id: &str) -> Result<bool, String> {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let Some(pos) = entries.iter().position(|e| e.id == app_id) else {
            return Ok(false);
        };
        let mut next = entries.clone();
        next.remove(pos);
        if let Some(store) = &self.store {
            store.save(&next)?;
        }
        *entries = next;
        Ok(true)
    }
}

/// Live run state of a cataloged app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRunState {
    Stopped,
    Running,
}

/// Snapshot pairing an app [`AppEntry`] with its live [`AppRunState`] and package metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppStatus {
    pub entry: AppEntry,
    pub state: AppRunState,
    pub version: Option<String>,
    pub description: Option<String>,
    pub icon_bytes: Option<Arc<[u8]>>,
}

#[derive(Clone)]
struct DiscoveredPackage {
    entry: AppEntry,
    version: Option<String>,
    description: Option<String>,
    icon_bytes: Option<Arc<[u8]>>,
}

/// Pure-Rust multi-app lifecycle controller built on [`System`], [`PackageStore`], and
/// [`AppCatalog`].
///
/// Discovers installed `Presentation::Window` packages directly from `System::packages()` (so
/// `manifest.toml` is the single source of truth for name, version, description, and icon), merges
/// any desktop dev `LocalWasm` shortcuts from `AppCatalog`, tracks running [`AppSession`]s, cleans
/// up windows on exit, and publishes change revisions via [`subscribe_changes`](Self::subscribe_changes).
pub struct AppManager {
    system: Arc<System>,
    catalog: AppCatalog,
    installed_packages: Mutex<Vec<DiscoveredPackage>>,
    all_installed: Mutex<Vec<PackageManifest>>,
    windows: Option<Arc<dyn WindowManager>>,
    sessions: Arc<Mutex<HashMap<String, Arc<AppSession>>>>,
    changes_tx: watch::Sender<u64>,
}

impl AppManager {
    pub fn new(system: Arc<System>, catalog: AppCatalog) -> Self {
        let (changes_tx, _) = watch::channel(0u64);
        Self {
            system,
            catalog,
            installed_packages: Mutex::new(Vec::new()),
            all_installed: Mutex::new(Vec::new()),
            windows: None,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            changes_tx,
        }
    }

    /// Attaches a host [`WindowManager`] for focus-on-relaunch and window cleanup on stop/exit.
    pub fn with_windows(mut self, windows: Arc<dyn WindowManager>) -> Self {
        self.windows = Some(windows);
        self
    }

    pub fn system(&self) -> &Arc<System> {
        &self.system
    }

    pub fn catalog(&self) -> &AppCatalog {
        &self.catalog
    }

    pub fn windows(&self) -> Option<&Arc<dyn WindowManager>> {
        self.windows.as_ref()
    }

    /// Returns a watch receiver bumped whenever the catalog, installed packages, or running
    /// session set changes.
    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes_tx.subscribe()
    }

    fn notify_changed(&self) {
        self.changes_tx.send_modify(|rev| *rev += 1);
    }

    /// Reloads installed `Presentation::Window` packages and their icons from `System::packages()`.
    pub async fn refresh_packages(&self) -> Result<(), String> {
        let Some(store) = self.system.packages() else {
            return Ok(());
        };
        let manifests = store
            .list()
            .await
            .map_err(|e| format!("failed to list installed packages: {e}"))?;

        let mut discovered = Vec::new();
        for manifest in &manifests {
            if !manifest.is_window_app() {
                continue;
            }
            let icon_bytes = match store.get(&manifest.id).await {
                Ok(pkg) => pkg.read_icon().await.ok().flatten().map(Arc::<[u8]>::from),
                Err(_) => continue,
            };
            discovered.push(DiscoveredPackage {
                entry: AppEntry::package(&manifest.id, &manifest.name, &manifest.id),
                version: manifest.version.clone(),
                description: manifest.description.clone(),
                icon_bytes,
            });
        }

        *self.all_installed.lock().unwrap_or_else(|p| p.into_inner()) = manifests;
        *self
            .installed_packages
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = discovered;
        self.notify_changed();
        Ok(())
    }

    fn require_package_manager(&self) -> Result<&Arc<dyn PackageManager>, String> {
        self.system
            .package_manager()
            .ok_or_else(|| "no package manager configured on System".to_owned())
    }

    async fn finish_install(&self, manifest: PackageManifest) -> Result<PackageManifest, String> {
        self.stop(&manifest.id);
        let _ = self.catalog.remove(&manifest.id);
        self.refresh_packages().await?;
        Ok(manifest)
    }

    /// Installs a `.wapk` archive file via the OS [`PackageManager`], stops any running old
    /// instance of the package, and refreshes.
    pub async fn install_wapk_file(&self, path: &Path) -> Result<PackageManifest, String> {
        let pm = self.require_package_manager()?;
        let manifest = pm
            .install_wapk_file(path)
            .await
            .map_err(|e| format!("failed to install .wapk: {e}"))?;
        self.finish_install(manifest).await
    }

    /// Installs a `.wapk` archive from in-memory bytes via the OS [`PackageManager`], stops any
    /// running old instance, and refreshes.
    pub async fn install_wapk_bytes(&self, bytes: &[u8]) -> Result<PackageManifest, String> {
        let pm = self.require_package_manager()?;
        let manifest = pm
            .install_wapk_bytes(bytes)
            .await
            .map_err(|e| format!("failed to install .wapk: {e}"))?;
        self.finish_install(manifest).await
    }

    /// Verifies `bytes` against `expected_sha256`, installs via [`PackageManager`], stops any
    /// running old instance, and refreshes.
    pub async fn install_verified_wapk_bytes(
        &self,
        bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<PackageManifest, String> {
        let pm = self.require_package_manager()?;
        let manifest = pm
            .install_verified_wapk_bytes(bytes, expected_sha256)
            .await
            .map_err(|e| format!("failed to install verified .wapk: {e}"))?;
        self.finish_install(manifest).await
    }

    /// Installs `pkg_id` from `source_override` (or configured sources) via the OS
    /// [`PackageManager`], stops any running old instance, and refreshes.
    pub async fn install_from_source(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
    ) -> Result<PackageManifest, String> {
        let pm = self.require_package_manager()?;
        let manifest = pm
            .install_from_source(pkg_id, source_override)
            .await
            .map_err(|e| e.to_string())?;
        self.finish_install(manifest).await
    }

    /// Like [`install_from_source`](Self::install_from_source), forwarding download and install
    /// progress to `on_progress`.
    pub async fn install_from_source_with_progress(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
        on_progress: ProgressCallback,
    ) -> Result<PackageManifest, String> {
        let pm = self.require_package_manager()?;
        let manifest = pm
            .install_from_source_with_progress(pkg_id, source_override, on_progress)
            .await
            .map_err(|e| e.to_string())?;
        self.finish_install(manifest).await
    }

    /// Returns manifests of all installed packages (both Window apps and Terminal tools).
    pub fn installed_packages(&self) -> Vec<PackageManifest> {
        self.all_installed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Stops `pkg_id` if running, removes it from the catalog and/or uninstalls it via
    /// [`PackageManager`] (including Terminal-only packages), and refreshes.
    pub async fn uninstall_package_by_id(&self, pkg_id: &str) -> Result<bool, String> {
        self.stop(pkg_id);
        let mut removed = self.catalog.remove(pkg_id)?;
        let mut uninstalled_pkg = false;
        if let Some(pm) = self.system.package_manager()
            && pm
                .uninstall(pkg_id)
                .await
                .map_err(|e| format!("failed to uninstall `{pkg_id}`: {e}"))?
        {
            removed = true;
            uninstalled_pkg = true;
        }
        if uninstalled_pkg {
            self.refresh_packages().await?;
        } else if removed {
            self.notify_changed();
        }
        Ok(removed)
    }

    /// Wraps a bare `.wasm` byte slice into an installed package via [`PackageManager`], stops any
    /// running old instance, and refreshes.
    pub async fn install_bare_wasm_bytes(
        &self,
        name_hint: &str,
        bytes: &[u8],
    ) -> Result<PackageManifest, String> {
        let pm = self.require_package_manager()?;
        let manifest = pm
            .install_bare_wasm_bytes(name_hint, bytes)
            .await
            .map_err(|e| format!("failed to install .wasm: {e}"))?;
        self.finish_install(manifest).await
    }

    /// Lists all discovered Window packages and local catalog apps with their current run state.
    pub fn apps(&self) -> Vec<AppStatus> {
        let discovered = self
            .installed_packages
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let catalog_entries = self.catalog.list();
        let sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());

        let mut seen = HashSet::with_capacity(discovered.len() + catalog_entries.len());
        let mut out = Vec::with_capacity(discovered.len() + catalog_entries.len());

        for pkg in discovered {
            let state = if sessions.contains_key(&pkg.entry.id) {
                AppRunState::Running
            } else {
                AppRunState::Stopped
            };
            seen.insert(pkg.entry.id.clone());
            out.push(AppStatus {
                entry: pkg.entry,
                state,
                version: pkg.version,
                description: pkg.description,
                icon_bytes: pkg.icon_bytes,
            });
        }

        for entry in catalog_entries {
            if !seen.insert(entry.id.clone()) {
                continue;
            }
            let state = if sessions.contains_key(&entry.id) {
                AppRunState::Running
            } else {
                AppRunState::Stopped
            };
            out.push(AppStatus {
                entry,
                state,
                version: None,
                description: None,
                icon_bytes: None,
            });
        }

        out
    }

    fn resolve_entry(&self, query: &str) -> Result<AppEntry, String> {
        let installed = self
            .installed_packages
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(pkg) = installed.iter().find(|p| p.entry.id == query) {
            return Ok(pkg.entry.clone());
        }
        if let Some(entry) = self.catalog.get(query) {
            return Ok(entry);
        }
        if !query.contains('/') && !query.contains('.') {
            let mut matches: Vec<AppEntry> = installed
                .iter()
                .filter(|p| {
                    let tail = p.entry.id.rsplit('/').next().unwrap_or(&p.entry.id);
                    tail.eq_ignore_ascii_case(query) || p.entry.name.eq_ignore_ascii_case(query)
                })
                .map(|p| p.entry.clone())
                .collect();
            for entry in self.catalog.list() {
                if matches.iter().any(|m| m.id == entry.id) {
                    continue;
                }
                let tail = entry.id.rsplit('/').next().unwrap_or(&entry.id);
                if tail.eq_ignore_ascii_case(query) || entry.name.eq_ignore_ascii_case(query) {
                    matches.push(entry);
                }
            }
            match matches.as_slice() {
                [only] => return Ok(only.clone()),
                [] => {}
                many => {
                    let ids = many
                        .iter()
                        .map(|m| m.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(format!(
                        "ambiguous app name `{query}` (matches: {ids}; specify full app id)"
                    ));
                }
            }
        }
        Err(format!("unknown app `{query}`"))
    }

    pub fn session(&self, app_id: &str) -> Option<Arc<AppSession>> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(app_id)
            .cloned()
    }

    pub fn is_running(&self, app_id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(app_id)
    }

    /// Registers or updates an app entry in the catalog and notifies observers.
    pub fn register(&self, entry: AppEntry) -> Result<(), String> {
        self.catalog.register(entry)?;
        self.notify_changed();
        Ok(())
    }

    /// Stops `app_id` if running, removes it from the catalog and/or uninstalls its package via
    /// [`PackageManager`], and notifies observers.
    pub async fn remove(&self, app_id: &str) -> Result<bool, String> {
        self.uninstall_package_by_id(app_id).await
    }

    /// Launches `app_id` from installed packages or the catalog, or returns the active
    /// [`AppSession`] if already running.
    pub async fn launch(&self, app_id: &str) -> Result<Arc<AppSession>, String> {
        if let Some(existing) = self.session(app_id) {
            return Ok(existing);
        }

        let entry = self.resolve_entry(app_id)?;
        if let Some(existing) = self.session(&entry.id) {
            return Ok(existing);
        }
        let target = entry.source.target_string();
        let launch = AppLaunch::new().with_capabilities(entry.capabilities);
        let session = Arc::new(self.system.launch_app(&entry.id, &target, launch).await?);

        {
            let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = sessions.get(&entry.id).cloned() {
                // Another concurrent `launch` won the race: terminate our duplicate cleanly.
                let _ = session.process.kill();
                return Ok(existing);
            }
            sessions.insert(entry.id.clone(), session.clone());
        }
        self.notify_changed();

        let watched_id = entry.id.clone();
        let watched_identity = session.app_id.clone();
        let watched_session = session.clone();
        let sessions = self.sessions.clone();
        let windows = self.windows.clone();
        let lifecycle_registry = self.system.lifecycle_registry().clone();
        let changes_tx = self.changes_tx.clone();
        tokio::spawn(async move {
            let _ = watched_session.wait().await;
            let removed = {
                let mut map = sessions.lock().unwrap_or_else(|p| p.into_inner());
                let is_same = map
                    .get(&watched_id)
                    .is_some_and(|curr| Arc::ptr_eq(curr, &watched_session));
                if is_same {
                    map.remove(&watched_id);
                    true
                } else {
                    false
                }
            };
            if removed {
                lifecycle_registry.remove(&watched_identity);
                if let Some(wm) = windows {
                    wm.close_app_windows(&watched_id);
                }
                changes_tx.send_modify(|rev| *rev += 1);
            }
        });

        Ok(session)
    }

    /// Focuses an existing window of `app_id` (canonical ID or unique short name) if running,
    /// or launches it otherwise.
    pub async fn focus_or_launch(&self, app_id: &str) -> Result<Arc<AppSession>, String> {
        let resolved_id = self
            .resolve_entry(app_id)
            .map(|e| e.id)
            .unwrap_or_else(|_| app_id.to_owned());
        if let Some(existing) = self.session(&resolved_id) {
            if let Some(wm) = &self.windows
                && let Some(win) = wm.windows().into_iter().find(|w| w.app_id == resolved_id)
            {
                wm.focus(win.view_id);
            }
            return Ok(existing);
        }
        self.launch(&resolved_id).await
    }

    /// Terminates a running app and closes any windows belonging to it.
    pub fn stop(&self, app_id: &str) -> bool {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(app_id);
        let Some(session) = removed else {
            return false;
        };
        let _ = session.process.job().kill();
        self.system.lifecycle_registry().remove(&session.app_id);
        if let Some(wm) = &self.windows {
            wm.close_app_windows(app_id);
        }
        self.notify_changed();
        true
    }

    /// Waits up to `grace` for `app_id`'s current session to exit on its own (e.g. after the user
    /// swipes away its last mobile card/tab), terminating it if it is still running with zero open
    /// windows. Never terminates a relaunched session or an app that opened a new window.
    pub fn stop_if_unresponsive(&self, app_id: &str, grace: std::time::Duration) {
        let Some(target) = self.session(app_id) else {
            return;
        };
        let app_id = app_id.to_owned();
        let sessions = self.sessions.clone();
        let windows = self.windows.clone();
        let lifecycle_registry = self.system.lifecycle_registry().clone();
        let changes_tx = self.changes_tx.clone();
        self.system.runtime().spawn(async move {
            tokio::select! {
                _ = target.wait() => return,
                _ = tokio::time::sleep(grace) => {}
            }
            if windows
                .as_ref()
                .is_some_and(|wm| wm.windows().iter().any(|w| w.app_id == app_id))
            {
                return;
            }
            let removed = {
                let mut map = sessions.lock().unwrap_or_else(|p| p.into_inner());
                let is_same = map
                    .get(&app_id)
                    .is_some_and(|curr| Arc::ptr_eq(curr, &target));
                if is_same {
                    map.remove(&app_id);
                    true
                } else {
                    false
                }
            };
            if removed {
                let _ = target.process.job().kill();
                lifecycle_registry.remove(&target.app_id);
                changes_tx.send_modify(|rev| *rev += 1);
            }
        });
    }

    /// Terminates all currently running apps and closes their windows.
    pub fn stop_all(&self) {
        let drained: Vec<(String, Arc<AppSession>)> = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .collect();
        if drained.is_empty() {
            return;
        }
        for (app_id, session) in drained {
            let _ = session.process.job().kill();
            self.system.lifecycle_registry().remove(&session.app_id);
            if let Some(wm) = &self.windows {
                wm.close_app_windows(&app_id);
            }
        }
        self.notify_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use waos_cap_views::{ManagedWindow, ViewId};

    struct MockWindowManager {
        windows: Mutex<Vec<ManagedWindow>>,
        focused: Mutex<Vec<ViewId>>,
        closed_apps: Mutex<Vec<String>>,
    }

    impl MockWindowManager {
        fn new() -> Self {
            Self {
                windows: Mutex::new(Vec::new()),
                focused: Mutex::new(Vec::new()),
                closed_apps: Mutex::new(Vec::new()),
            }
        }
    }

    impl WindowManager for MockWindowManager {
        fn windows(&self) -> Vec<ManagedWindow> {
            self.windows
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        }

        fn focus(&self, view_id: ViewId) {
            self.focused
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(view_id);
        }

        fn close(&self, view_id: ViewId) {
            self.windows
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|w| w.view_id != view_id);
        }

        fn close_app_windows(&self, app_id: &str) {
            self.closed_apps
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(app_id.to_owned());
            self.windows
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|w| w.app_id != app_id);
        }
    }

    #[test]
    fn json_catalog_store_roundtrips_and_updates_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JsonCatalogStore::new(dir.path().join("apps.json")));

        let catalog = AppCatalog::with_store(store.clone()).unwrap();
        assert!(catalog.list().is_empty());

        let a = AppEntry::from_wasm_path("/tmp/gpui-hello.wasm");
        assert_eq!(a.id, "gpui-hello");
        assert_eq!(a.name, "Gpui Hello");
        let b = AppEntry::package("notes", "Notes", "com.example.notes");

        catalog.register(a.clone()).unwrap();
        catalog.register(b.clone()).unwrap();

        let mut updated_a = a;
        updated_a.name = "GPUI Hello".to_owned();
        catalog.register(updated_a.clone()).unwrap();

        // Reload from disk and verify order + update preserved.
        let reloaded = AppCatalog::with_store(store).unwrap();
        let list = reloaded.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], updated_a);
        assert_eq!(list[1], b);

        assert!(reloaded.remove("gpui-hello").unwrap());
        assert!(!reloaded.remove("gpui-hello").unwrap());
        assert_eq!(reloaded.list().len(), 1);
    }

    #[tokio::test]
    async fn app_manager_notifies_changes_and_rejects_unknown_app() {
        let system = Arc::new(
            System::builder(tokio::runtime::Handle::current())
                .build()
                .unwrap(),
        );
        let wm = Arc::new(MockWindowManager::new());
        let manager = AppManager::new(system, AppCatalog::in_memory()).with_windows(wm);
        let mut rx = manager.subscribe_changes();

        manager
            .register(AppEntry::local_wasm("demo", "Demo", "/nonexistent.wasm"))
            .unwrap();
        assert_eq!(*rx.borrow_and_update(), 1);

        let apps = manager.apps();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].entry.id, "demo");
        assert_eq!(apps[0].state, AppRunState::Stopped);

        assert!(manager.launch("missing").await.is_err());
        assert!(!manager.stop("demo"));

        assert!(manager.remove("demo").await.unwrap());
        assert_eq!(*rx.borrow_and_update(), 2);
        assert!(manager.apps().is_empty());
    }

    #[tokio::test]
    async fn app_manager_discovers_window_packages_reads_icons_and_installs_wapk() {
        let tmp = tempfile::tempdir().unwrap();
        let pkgs_dir = tmp.path().join("packages");
        std::fs::create_dir_all(&pkgs_dir).unwrap();

        // Pre-install one Terminal package (should stay hidden from Launcher apps).
        let cli_dir = pkgs_dir.join("brush");
        std::fs::create_dir_all(cli_dir.join("bin")).unwrap();
        std::fs::write(
            cli_dir.join("manifest.toml"),
            "id = \"brush\"\nname = \"Brush\"\ndefault = \"main\"\n[components.main]\nentry = \"bin/brush.wasm\"\npresentation = \"terminal\"\n",
        )
        .unwrap();
        std::fs::write(cli_dir.join("bin/brush.wasm"), b"\0asm\x01\x00\x00\x00").unwrap();

        // Pack a Window package with an icon into a `.wapk` archive.
        let src = tmp.path().join("src-zed");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(src.join("assets")).unwrap();
        std::fs::write(
            src.join("manifest.toml"),
            "id = \"zed\"\nname = \"Zed\"\nversion = \"0.2.0\"\nicon = \"assets/icon.png\"\ndefault = \"main\"\n[components.main]\nentry = \"bin/zed.wasm\"\npresentation = \"window\"\n",
        )
        .unwrap();
        std::fs::write(src.join("bin/zed.wasm"), b"\0asm\x01\x00\x00\x00").unwrap();
        std::fs::write(src.join("assets/icon.png"), b"\x89PNG-zed-icon").unwrap();
        let wapk = tmp.path().join("zed.wapk");
        waos_cap_packages::pack_directory(&src, &wapk).unwrap();

        let host_dir = Arc::new(waos_cap_files::HostDirectory::open(&pkgs_dir).unwrap());
        let store = Arc::new(waos_cap_packages::DirPackageStore::new(host_dir));
        let http = Arc::new(waos_cap_http::SimulatedHttp::new(|_| {
            Err(waos_cap_http::HttpError::InternalError(Some(
                "offline test".into(),
            )))
        }));
        let pkg_mgr = Arc::new(waos_cap_packages::HostPackageManager::new(
            tmp.path(),
            &pkgs_dir,
            http,
        ));
        let system = Arc::new(
            System::builder(tokio::runtime::Handle::current())
                .with_packages(store)
                .with_package_manager(pkg_mgr)
                .build()
                .unwrap(),
        );
        let manager = AppManager::new(system, AppCatalog::in_memory());

        manager.refresh_packages().await.unwrap();
        assert!(manager.apps().is_empty(), "terminal packages stay hidden");

        manager.install_wapk_file(&wapk).await.unwrap();
        let apps = manager.apps();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].entry.id, "zed");
        assert_eq!(apps[0].entry.name, "Zed");
        assert_eq!(apps[0].version.as_deref(), Some("0.2.0"));
        assert_eq!(
            apps[0].icon_bytes.as_deref(),
            Some(&b"\x89PNG-zed-icon"[..])
        );

        assert!(manager.remove("zed").await.unwrap());
        assert!(manager.apps().is_empty());
        assert!(!pkgs_dir.join("zed").exists());
    }
}
