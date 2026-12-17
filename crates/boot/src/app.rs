//! Stateful App container and session management (`AppStorage`, `AppContainer`, `AppSession`,
//! `JsonMountStore`).
//!
//! Platform-agnostic and testable in-memory:
//! - Desktop / mobile frontends configure `AppStorage::HostRoot(path)` so each app gets isolated
//!   `/data`, `/cache`, `/tmp` directories and a host-private `mounts.json` outside `/data`.
//! - Headless unit and E2E tests use `AppStorage::Ephemeral` or `AppStorage::CustomStore(...)`
//!   with zero disk I/O and zero GUI host dependency.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use waos_cap_files::{
    DirHandle, DirRights, ExternalTarget, HostDirectory, MountRecord, MountStore, MountTable,
    PersistRef, StoredMount,
};
use waos_cap_lifecycle::Lifecycle;
use waos_cap_permissions::DefaultPermissionBroker;
use waos_kernel::{ExitStatus, ProcessHandle, RevokeGate, RevokeToken};

use crate::Stdio;

/// Factory producing a [`MountStore`] for a given `app_id`.
pub type MountStoreFactory = Arc<dyn Fn(&str) -> Arc<dyn MountStore> + Send + Sync>;

/// Platform hook that reopens and revokes persisted external mounts (for example backed by
/// Waft's `FileDialogs` bookmarks on desktop, iOS, and Android).
#[async_trait]
pub trait MountReopener: Send + Sync + 'static {
    async fn reopen(&self, stored: &StoredMount) -> Result<ExternalTarget, String>;

    fn revoke(&self, _stored: &StoredMount) {}
}

/// Where [`System::launch_app`](crate::System::launch_app) keeps per-app persistent state.
#[derive(Clone, Default)]
pub enum AppStorage {
    /// Ephemeral in-memory mounts, no automatic `/data`, `/cache`, `/tmp` disk directories.
    #[default]
    Ephemeral,
    /// Custom [`MountStore`] factory (e.g. an in-memory store for headless restart tests).
    CustomStore(MountStoreFactory),
    /// Host filesystem root (`<root>/<app_id>/{data,cache,tmp,mounts.json}`).
    HostRoot(PathBuf),
    /// Host filesystem root paired with a platform [`MountReopener`].
    HostRootWithReopener {
        root: PathBuf,
        reopener: Arc<dyn MountReopener>,
    },
}

impl AppStorage {
    /// Wraps a [`MountStore`] factory closure as [`AppStorage::CustomStore`].
    pub fn custom_store(
        make_store: impl Fn(&str) -> Arc<dyn MountStore> + Send + Sync + 'static,
    ) -> Self {
        Self::CustomStore(Arc::new(make_store))
    }

    /// Configures a host root with a platform [`MountReopener`].
    pub fn host_root_with_reopener(
        root: impl Into<PathBuf>,
        reopener: Arc<dyn MountReopener>,
    ) -> Self {
        Self::HostRootWithReopener {
            root: root.into(),
            reopener,
        }
    }
}

/// Prepared host-side container for one `app_id`: its `/data`, `/cache`, `/tmp` handles and
/// persistent [`MountTable`].
pub struct AppContainer {
    pub app_id: String,
    pub mounts: Arc<MountTable>,
    pub storage_mounts: Vec<(String, DirHandle)>,
}

impl AppContainer {
    pub fn open(storage: &AppStorage, app_id: impl Into<String>) -> Result<Self, String> {
        let app_id = app_id.into();
        match storage {
            AppStorage::Ephemeral => Ok(Self {
                app_id,
                mounts: Arc::new(MountTable::in_memory()),
                storage_mounts: Vec::new(),
            }),
            AppStorage::CustomStore(make_store) => {
                let store = make_store(&app_id);
                Ok(Self {
                    app_id,
                    mounts: Arc::new(MountTable::with_store(store)),
                    storage_mounts: Vec::new(),
                })
            }
            AppStorage::HostRoot(root) => Self::open_host_root(root, app_id, None),
            AppStorage::HostRootWithReopener { root, reopener } => {
                Self::open_host_root(root, app_id, Some(reopener.clone()))
            }
        }
    }

    fn open_host_root(
        root: &Path,
        app_id: String,
        reopener: Option<Arc<dyn MountReopener>>,
    ) -> Result<Self, String> {
        let app_root = root.join(&app_id);
        std::fs::create_dir_all(&app_root)
            .map_err(|e| format!("failed to create app state dir {}: {e}", app_root.display()))?;

        let mut storage_mounts = Vec::with_capacity(3);
        for (guest, subdir) in [("/data", "data"), ("/cache", "cache"), ("/tmp", "tmp")] {
            let host_dir = app_root.join(subdir);
            std::fs::create_dir_all(&host_dir)
                .map_err(|e| format!("failed to create app dir {}: {e}", host_dir.display()))?;
            let dir = Arc::new(
                HostDirectory::open(&host_dir)
                    .map_err(|e| format!("failed to open app dir {}: {e}", host_dir.display()))?,
            );
            storage_mounts.push((
                guest.to_owned(),
                DirHandle::new(dir, DirRights::READ_WRITE, RevokeToken::never()),
            ));
        }

        // Stored outside guest-writable `/data` so the guest can never tamper with its mount table.
        let mut store = JsonMountStore::new(app_root.join("mounts.json"));
        if let Some(reopener) = reopener {
            store = store.with_reopener(reopener);
        }
        let mounts = Arc::new(MountTable::with_store(Arc::new(store)));
        Ok(Self {
            app_id,
            mounts,
            storage_mounts,
        })
    }
}

/// Configuration for launching a managed app via [`System::launch_app`](crate::System::launch_app).
pub struct AppLaunch {
    pub stdio: Stdio,
    pub capabilities: Vec<String>,
    pub extra_mounts: Vec<(String, DirHandle)>,
    pub env_vars: Vec<(String, String)>,
    pub args: Vec<String>,
}

impl Default for AppLaunch {
    fn default() -> Self {
        Self::new()
    }
}

impl AppLaunch {
    pub fn new() -> Self {
        Self {
            stdio: Stdio::host(),
            capabilities: Vec::new(),
            extra_mounts: Vec::new(),
            env_vars: vec![("TMPDIR".to_owned(), "/tmp".to_owned())],
            args: Vec::new(),
        }
    }

    /// Standard capability set for a desktop GUI app (display, fonts, GPU, system, clipboard,
    /// file-picker, and audio playback).
    pub fn desktop() -> Self {
        Self::new().with_capabilities([
            waos_cap_views::CAP_VIEWS_DISPLAY,
            waos_cap_fonts::CAP_FONTS,
            waos_cap_gpu::CAP_GPU,
            waos_cap_system::CAP_SYSTEM,
            waos_cap_clipboard::CAP_CLIPBOARD_READ,
            waos_cap_clipboard::CAP_CLIPBOARD_WRITE,
            waos_cap_file_picker::CAP_FILE_PICKER,
            waos_cap_opener::CAP_OPENER,
            waos_cap_audio::CAP_AUDIO,
            waos_cap_http::CAP_HTTP,
            waos_cap_sockets::CAP_SOCKETS,
        ])
    }

    pub fn with_stdio(mut self, stdio: Stdio) -> Self {
        self.stdio = stdio;
        self
    }

    pub fn with_capability(mut self, cap: impl Into<String>) -> Self {
        self.capabilities.push(cap.into());
        self
    }

    pub fn with_capabilities(mut self, caps: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.capabilities.extend(caps.into_iter().map(Into::into));
        self
    }

    pub fn with_mount(mut self, guest_path: impl Into<String>, cap: DirHandle) -> Self {
        self.extra_mounts.push((guest_path.into(), cap));
        self
    }

    pub fn with_env_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_vars.push((key.into(), value.into()));
        self
    }

    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }
}

/// A running managed app instance owning its process handle, external [`MountTable`], and live
/// capability `RevokeGate`s (ready for Inspector controls).
pub struct AppSession {
    pub app_id: String,
    pub process: ProcessHandle,
    pub mounts: Arc<MountTable>,
    pub lifecycle: Lifecycle,
    gates: HashMap<String, RevokeGate>,
    broker: Option<Arc<DefaultPermissionBroker>>,
}

impl AppSession {
    pub(crate) fn new(
        app_id: String,
        process: ProcessHandle,
        mounts: Arc<MountTable>,
        lifecycle: Lifecycle,
        gates: HashMap<String, RevokeGate>,
        broker: Option<Arc<DefaultPermissionBroker>>,
    ) -> Self {
        Self {
            app_id,
            process,
            mounts,
            lifecycle,
            gates,
            broker,
        }
    }

    /// Live-revokes a startup or dynamically granted capability (e.g. `"audio"`, `"packages.read"`).
    pub fn revoke_capability(&self, capability: &str) -> bool {
        let mut revoked = false;
        if let Some(gate) = self.gates.get(capability) {
            gate.revoke();
            revoked = true;
        }
        if let Some(broker) = &self.broker
            && broker.revoke_for(&self.app_id, capability)
        {
            revoked = true;
        }
        revoked
    }

    /// Lists all active external mounts granted to this app.
    pub fn external_mounts(&self) -> Vec<MountRecord> {
        self.mounts.list()
    }

    /// Live-revokes an external mount by ID (invalidating open files, unbinding from `Namespace`,
    /// and removing it from persistence).
    pub fn revoke_mount(&self, mount_id: &str) -> bool {
        self.mounts.revoke(self.process.namespace(), mount_id)
    }

    /// Waits for the app's root process to exit.
    pub async fn wait(&self) -> ExitStatus {
        self.process.wait().await
    }
}

/// JSON-file [`MountStore`] persisting an app's external mounts atomically to `path`
/// (e.g. `<state_root>/<app_id>/mounts.json`).
pub struct JsonMountStore {
    path: PathBuf,
    reopener: Option<Arc<dyn MountReopener>>,
}

impl JsonMountStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            reopener: None,
        }
    }

    pub fn with_reopener(mut self, reopener: Arc<dyn MountReopener>) -> Self {
        self.reopener = Some(reopener);
        self
    }
}

#[derive(Serialize, Deserialize)]
struct SerializedMount {
    id: String,
    display_name: String,
    read: bool,
    write: bool,
    mutate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_hex: Option<String>,
    // Legacy v0.1.x fields accepted on load for seamless upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opaque_scheme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opaque_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opaque_data_hex: Option<String>,
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let (chunks, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len());
    for &[hi_b, lo_b] in chunks {
        let hi = (hi_b as char).to_digit(16)?;
        let lo = (lo_b as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

impl From<&StoredMount> for SerializedMount {
    fn from(m: &StoredMount) -> Self {
        Self {
            id: m.id.clone(),
            display_name: m.display_name.clone(),
            read: m.rights.read,
            write: m.rights.write,
            mutate: m.rights.mutate,
            identity: Some(m.persist.identity.clone()),
            token_hex: Some(hex_encode(&m.persist.token)),
            host_path: None,
            opaque_scheme: None,
            opaque_id: None,
            opaque_data_hex: None,
        }
    }
}

impl TryFrom<SerializedMount> for StoredMount {
    type Error = &'static str;

    fn try_from(m: SerializedMount) -> Result<Self, Self::Error> {
        let persist = if let (Some(identity), Some(hex)) = (m.identity, m.token_hex) {
            let token = hex_decode(&hex).ok_or("invalid hex in token_hex")?;
            PersistRef::new(identity, token)
        } else if let Some(path) = m.host_path {
            PersistRef::host_path(&path)
        } else if let (Some(scheme), Some(id), Some(hex)) =
            (m.opaque_scheme, m.opaque_id, m.opaque_data_hex)
        {
            let token = hex_decode(&hex).ok_or("invalid hex in opaque_data_hex")?;
            PersistRef::new(format!("{scheme}:{id}"), token)
        } else {
            return Err("mount record missing persistence token");
        };
        Ok(Self {
            id: m.id,
            display_name: m.display_name,
            rights: DirRights {
                read: m.read,
                write: m.write,
                mutate: m.mutate,
            },
            persist,
        })
    }
}

fn reopen_host_path(stored: &StoredMount) -> Result<ExternalTarget, String> {
    let path_str = std::str::from_utf8(&stored.persist.token)
        .map_err(|err| format!("invalid UTF-8 host path token: {err}"))?;
    let path = Path::new(path_str);
    let metadata = std::fs::metadata(path)
        .map_err(|err| format!("failed to stat {}: {err}", path.display()))?;
    let target = if metadata.is_dir() {
        ExternalTarget::host_dir(path, stored.rights.write)
    } else if metadata.is_file() {
        ExternalTarget::host_file(path, stored.rights.write)
    } else {
        return Err(format!(
            "{} is neither a regular file nor a directory",
            path.display()
        ));
    }
    .map_err(|err| format!("failed to reopen {}: {err}", path.display()))?;
    Ok(target.with_persist(Some(stored.persist.clone())))
}

#[async_trait]
impl MountStore for JsonMountStore {
    fn load(&self) -> Vec<StoredMount> {
        let Ok(bytes) = std::fs::read(&self.path) else {
            return Vec::new();
        };
        match serde_json::from_slice::<Vec<SerializedMount>>(&bytes) {
            Ok(list) => list
                .into_iter()
                .filter_map(|m| StoredMount::try_from(m).ok())
                .collect(),
            Err(err) => {
                eprintln!(
                    "waos-boot: ignoring unreadable mount store {}: {err}",
                    self.path.display()
                );
                Vec::new()
            }
        }
    }

    fn save(&self, mounts: &[StoredMount]) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create mount store dir: {e}"))?;
        }
        let serialized: Vec<SerializedMount> = mounts.iter().map(Into::into).collect();
        let json = serde_json::to_vec_pretty(&serialized)
            .map_err(|e| format!("failed to serialize mounts: {e}"))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json)
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .map_err(|e| format!("failed to commit {}: {e}", self.path.display()))?;
        Ok(())
    }

    async fn reopen(&self, stored: &StoredMount) -> Result<ExternalTarget, String> {
        match &self.reopener {
            Some(reopener) => reopener.reopen(stored).await,
            None => reopen_host_path(stored),
        }
    }

    fn revoke(&self, stored: &StoredMount) {
        if let Some(reopener) = &self.reopener {
            reopener.revoke(stored);
        }
    }
}

#[cfg(test)]
mod tests {
    use waos_cap_files::FsHandle;
    use waos_kernel::{Kernel, ProcessEnv};

    use super::*;

    #[tokio::test]
    async fn json_mount_store_persists_and_reopens_across_app_containers() {
        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let music = tmp.path().join("Music");
        std::fs::create_dir_all(&music).unwrap();
        std::fs::write(music.join("song.flac"), b"music").unwrap();

        let storage = AppStorage::HostRoot(state_root.clone());
        let kernel = Kernel::new(tokio::runtime::Handle::current());

        // First launch: mount ~/Music and verify mounts.json lives outside guest /data.
        let c1 = AppContainer::open(&storage, "hummingbird").unwrap();
        let proc1 = kernel
            .root_job()
            .create_process("hummingbird", ProcessEnv::new())
            .unwrap();
        let entry = c1
            .mounts
            .mount(
                proc1.namespace(),
                ExternalTarget::host_dir(&music, true).unwrap(),
            )
            .unwrap();
        assert!(state_root.join("hummingbird/mounts.json").exists());
        assert!(!state_root.join("hummingbird/data/mounts.json").exists());

        // Second launch: fresh AppContainer automatically restores the exact same mount path.
        let c2 = AppContainer::open(&storage, "hummingbird").unwrap();
        let env2 = c2.mounts.restore_into(ProcessEnv::new()).await;
        let proc2 = kernel
            .root_job()
            .create_process("hummingbird", env2)
            .unwrap();
        assert!(proc2.namespace().get::<FsHandle>(&entry.path).is_some());
        assert_eq!(c2.mounts.list().len(), 1);
        assert_eq!(c2.mounts.list()[0].guest_path, entry.path);

        let _ = proc1.kill();
        let _ = proc2.kill();
    }

    struct TestReopener {
        dir: PathBuf,
        refreshed_token: Option<Vec<u8>>,
        revoked: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait]
    impl MountReopener for TestReopener {
        async fn reopen(&self, stored: &StoredMount) -> Result<ExternalTarget, String> {
            assert_eq!(stored.persist.token, b"\xde\xad\xbe\xef");
            let next_persist = match &self.refreshed_token {
                Some(token) => PersistRef::new(stored.persist.identity.clone(), token.clone()),
                None => stored.persist.clone(),
            };
            ExternalTarget::host_dir(&self.dir, stored.rights.write)
                .map(|t| t.with_persist(Some(next_persist)))
                .map_err(|e| e.to_string())
        }

        fn revoke(&self, stored: &StoredMount) {
            self.revoked.lock().unwrap().push(stored.id.clone());
        }
    }

    #[tokio::test]
    async fn json_mount_store_reopens_refreshes_and_revokes_platform_bookmarks() {
        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let docs = tmp.path().join("Docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("note.txt"), b"hello").unwrap();

        let reopener = Arc::new(TestReopener {
            dir: docs.clone(),
            refreshed_token: Some(b"\xca\xfe".to_vec()),
            revoked: std::sync::Mutex::new(Vec::new()),
        });
        let storage = AppStorage::host_root_with_reopener(state_root.clone(), reopener.clone());
        let kernel = Kernel::new(tokio::runtime::Handle::current());

        let c1 = AppContainer::open(&storage, "notes").unwrap();
        let proc1 = kernel
            .root_job()
            .create_process("notes", ProcessEnv::new())
            .unwrap();
        let target = ExternalTarget::host_dir(&docs, true)
            .unwrap()
            .with_persist(Some(PersistRef::new(
                "file:///Docs",
                b"\xde\xad\xbe\xef".to_vec(),
            )));
        let entry = c1.mounts.mount(proc1.namespace(), target).unwrap();

        let c2 = AppContainer::open(&storage, "notes").unwrap();
        let env2 = c2.mounts.restore_into(ProcessEnv::new()).await;
        let proc2 = kernel.root_job().create_process("notes", env2).unwrap();
        assert!(proc2.namespace().get::<FsHandle>(&entry.path).is_some());
        assert_eq!(c2.mounts.list().len(), 1);

        // Refreshed token must be written back to mounts.json.
        let reloaded = JsonMountStore::new(state_root.join("notes/mounts.json")).load();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].persist.token, b"\xca\xfe");

        assert!(c2.mounts.revoke(proc2.namespace(), &entry.id));
        assert_eq!(*reopener.revoked.lock().unwrap(), vec![entry.id]);

        let _ = proc1.kill();
        let _ = proc2.kill();
    }

    #[test]
    fn json_mount_store_loads_legacy_v0_1_records() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mounts.json");
        let legacy = serde_json::json!([
            {
                "id": "abc123",
                "display_name": "Docs",
                "read": true,
                "write": true,
                "mutate": true,
                "host_path": "/tmp/Docs",
                "is_directory": true
            },
            {
                "id": "def456",
                "display_name": "Notes",
                "read": true,
                "write": false,
                "mutate": false,
                "opaque_scheme": "ios-bookmark",
                "opaque_id": "/var/mobile/Notes",
                "opaque_data_hex": "deadbeef",
                "is_directory": true
            }
        ]);
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();

        let loaded = JsonMountStore::new(&path).load();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].persist.identity, "host:/tmp/Docs");
        assert_eq!(loaded[0].persist.token, b"/tmp/Docs");
        assert_eq!(loaded[1].persist.identity, "ios-bookmark:/var/mobile/Notes");
        assert_eq!(loaded[1].persist.token, b"\xde\xad\xbe\xef");
    }
}
