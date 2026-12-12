//! Dynamic external-file mount mechanism (`MountTable`, `ExternalTarget`, `MountStore`).
//!
//! Capabilities that obtain user-approved external files or directories (`file-picker`,
//! `data-transfer` clipboard / drag-and-drop) produce an [`ExternalTarget`] without touching
//! `Namespace` or `/mounts`. [`MountTable`] is the single owner of mounting those targets into
//! `/mounts/<id>/...`, deduplicating by canonical resource identity, upgrading rights in place,
//! attaching per-mount `RevokeGate`s for inspector revocation, and delegating persistence to an
//! optional [`MountStore`].

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use waos_kernel::{Namespace, ProcessEnv, RevokeGate};

use crate::{
    DirHandle, DirRights, DirWatch, Directory, Entry, File, FileError, FsHandle, HostDirectory,
    Metadata, Node, OpenOptions, SingleFileDir,
};

/// Internal host service path where a process's [`MountTable`] is bound in its `Namespace`.
pub const SERVICE_MOUNTS: &str = "fs.mounts";

/// Platform-level locator used to deduplicate and reopen a persisted external mount across runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersistRef {
    HostPath {
        path: PathBuf,
        is_directory: bool,
    },
    /// Platform-specific persistent authorization token (e.g. iOS Security-Scoped Bookmark or
    /// Android persistable SAF URI), reopened by the host OS's [`MountStore`].
    Opaque {
        scheme: String,
        id: String,
        data: Vec<u8>,
        is_directory: bool,
    },
}

impl PersistRef {
    /// Deterministic canonical key used for deduplication and stable mount ID generation.
    pub fn canonical_key(&self) -> String {
        match self {
            PersistRef::HostPath { path, is_directory } => {
                let kind = if *is_directory { "dir" } else { "file" };
                format!("host:{kind}:{}", path.to_string_lossy())
            }
            PersistRef::Opaque {
                scheme,
                id,
                is_directory,
                ..
            } => {
                let kind = if *is_directory { "dir" } else { "file" };
                format!("{scheme}:{kind}:{id}")
            }
        }
    }
}

/// Wraps any [`Directory`] with an RAII resource guard (e.g. an iOS
/// `stopAccessingSecurityScopedResource` handle) that drops automatically when the mount is
/// revoked or the app exits.
pub struct ScopedDirectory<G: Send + Sync + 'static> {
    inner: Arc<dyn Directory>,
    _guard: G,
}

impl<G: Send + Sync + 'static> ScopedDirectory<G> {
    pub fn new(inner: Arc<dyn Directory>, guard: G) -> Self {
        Self {
            inner,
            _guard: guard,
        }
    }
}

#[async_trait]
impl<G: Send + Sync + 'static> Directory for ScopedDirectory<G> {
    fn as_any(&self) -> &dyn Any {
        self.inner.as_any()
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        self.inner.open(path, options).await
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        self.inner.entries().await
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        self.inner.stat(path, follow_links).await
    }

    async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        self.inner.create_directory(path).await
    }

    async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        self.inner.remove_directory(path).await
    }

    async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        self.inner.remove_file(path).await
    }

    async fn rename_to(
        &self,
        from: &str,
        to_dir: &dyn Directory,
        to: &str,
    ) -> Result<(), FileError> {
        self.inner.rename_to(from, to_dir, to).await
    }

    async fn read_link(&self, path: &str) -> Result<String, FileError> {
        self.inner.read_link(path).await
    }

    async fn watch(&self, recursive: bool, latency: Duration) -> Result<DirWatch, FileError> {
        self.inner.watch(recursive, latency).await
    }
}

/// An external file or directory approved by the user, not yet mounted into any `Namespace`.
pub struct ExternalTarget {
    pub dir: Arc<dyn Directory>,
    /// `Some(name)` when `dir` is a single-file wrapper (`SingleFileDir`); `None` for a directory.
    pub file_name: Option<String>,
    pub display_name: String,
    pub rights: DirRights,
    /// `None` for session-only targets (e.g. ephemeral promised files).
    pub persist: Option<PersistRef>,
}

impl ExternalTarget {
    /// Opens a host directory as a persistable `ExternalTarget`.
    pub fn host_dir(path: impl AsRef<Path>, writable: bool) -> io::Result<Self> {
        let canonical = canonical_or_owned(path.as_ref());
        let dir = HostDirectory::open(&canonical)?;
        let display_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("folder")
            .to_owned();
        Ok(Self {
            dir: Arc::new(dir),
            file_name: None,
            display_name,
            rights: rights_for(writable),
            persist: Some(PersistRef::HostPath {
                path: canonical,
                is_directory: true,
            }),
        })
    }

    /// Opens a single host file (confined via `SingleFileDir`) as a persistable `ExternalTarget`.
    /// Works even if the file does not exist yet (e.g. `save-file` targets).
    pub fn host_file(path: impl AsRef<Path>, writable: bool) -> io::Result<Self> {
        let canonical = canonical_file_path(path.as_ref());
        let dir = SingleFileDir::open_host_file(&canonical, None)?;
        let display_name = dir.file_name().to_owned();
        Ok(Self {
            dir: Arc::new(dir),
            file_name: Some(display_name.clone()),
            display_name,
            rights: rights_for(writable),
            persist: Some(PersistRef::HostPath {
                path: canonical,
                is_directory: false,
            }),
        })
    }

    /// Wraps an arbitrary `File` as a session-only (non-persisted) single-file target.
    pub fn ephemeral_file(name: impl Into<String>, file: Arc<dyn File>, rights: DirRights) -> Self {
        let name = name.into();
        let dir = SingleFileDir::from_file(name.clone(), file);
        Self {
            dir: Arc::new(dir),
            file_name: Some(name.clone()),
            display_name: name,
            rights,
            persist: None,
        }
    }

    /// Wraps an arbitrary `Directory` as a session-only (non-persisted) directory target.
    pub fn ephemeral_dir(
        name: impl Into<String>,
        dir: Arc<dyn Directory>,
        rights: DirRights,
    ) -> Self {
        Self {
            dir,
            file_name: None,
            display_name: name.into(),
            rights,
            persist: None,
        }
    }

    pub fn is_directory(&self) -> bool {
        self.file_name.is_none()
    }

    /// Overrides the persistence locator attached to this target (e.g. attaching an iOS
    /// security-scoped bookmark while keeping the opened `Directory`).
    pub fn with_persist(mut self, persist: PersistRef) -> Self {
        self.persist = Some(persist);
        self
    }

    /// Ties an RAII guard's lifetime to this target's [`Directory`] so revoking the mount
    /// automatically releases platform sandbox resources.
    pub fn with_guard<G: Send + Sync + 'static>(mut self, guard: G) -> Self {
        self.dir = Arc::new(ScopedDirectory::new(self.dir, guard));
        self
    }
}

/// Guest-visible result returned after [`MountTable::mount`] binds a target into a `Namespace`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountedEntry {
    pub id: String,
    pub path: String,
    pub display_name: String,
    pub is_directory: bool,
}

/// Summary of an active external mount (for Inspector UIs and auditing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountRecord {
    pub id: String,
    pub guest_path: String,
    pub display_name: String,
    pub is_directory: bool,
    pub rights: DirRights,
    pub persistent: bool,
}

/// Serializable record passed to and loaded from [`MountStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMount {
    pub id: String,
    pub display_name: String,
    pub rights: DirRights,
    pub persist: PersistRef,
}

/// Persistence and reopen backend for [`MountTable`] (in-memory for tests, JSON file on desktop,
/// or security-scoped bookmarks / SAF URIs on sandboxed mobile platforms).
pub trait MountStore: Send + Sync + 'static {
    fn load(&self) -> Vec<StoredMount>;
    fn save(&self, mounts: &[StoredMount]) -> Result<(), String>;
    fn reopen(&self, stored: &StoredMount) -> Result<ExternalTarget, String>;
}

struct ActiveMount {
    id: String,
    mount_point: String,
    guest_path: String,
    display_name: String,
    is_directory: bool,
    rights: DirRights,
    dir: Arc<dyn Directory>,
    gate: RevokeGate,
    persist: Option<PersistRef>,
}

impl ActiveMount {
    fn record(&self) -> MountRecord {
        MountRecord {
            id: self.id.clone(),
            guest_path: self.guest_path.clone(),
            display_name: self.display_name.clone(),
            is_directory: self.is_directory,
            rights: self.rights,
            persistent: self.persist.is_some(),
        }
    }

    fn mounted_entry(&self) -> MountedEntry {
        MountedEntry {
            id: self.id.clone(),
            path: self.guest_path.clone(),
            display_name: self.display_name.clone(),
            is_directory: self.is_directory,
        }
    }
}

/// Per-app dynamic external mount table owning path allocation, deduplication, live per-mount
/// revocation, and optional persistence across restarts.
pub struct MountTable {
    store: Option<Arc<dyn MountStore>>,
    entries: Mutex<Vec<ActiveMount>>,
    /// Persisted entries retained even if their host target is temporarily absent at restore time
    /// (e.g. an unplugged external drive).
    persisted: Mutex<Vec<StoredMount>>,
    next_ephemeral: AtomicU64,
}

impl MountTable {
    /// Creates an ephemeral in-memory mount table (ideal for CLI one-shots and tests).
    pub fn in_memory() -> Self {
        Self {
            store: None,
            entries: Mutex::new(Vec::new()),
            persisted: Mutex::new(Vec::new()),
            next_ephemeral: AtomicU64::new(1),
        }
    }

    /// Creates a mount table backed by `store`, preloading its persisted records.
    pub fn with_store(store: Arc<dyn MountStore>) -> Self {
        let loaded = store.load();
        Self {
            store: Some(store),
            entries: Mutex::new(Vec::new()),
            persisted: Mutex::new(loaded),
            next_ephemeral: AtomicU64::new(1),
        }
    }

    /// Restores all persisted mounts into `env` at their original `/mounts/<id>/...` paths.
    /// Entries whose backing host path is currently unavailable are logged and skipped without
    /// deleting their persisted record.
    pub fn restore_into(&self, mut env: ProcessEnv) -> ProcessEnv {
        let Some(store) = &self.store else {
            return env;
        };
        let stored_list = self
            .persisted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut active = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        for stored in stored_list {
            if active.iter().any(|e| e.id == stored.id) {
                continue;
            }
            match store.reopen(&stored) {
                Ok(target) => {
                    let is_directory = target.is_directory();
                    let (mount_point, guest_path) = mount_paths(
                        &stored.id,
                        &stored.display_name,
                        target.file_name.as_deref(),
                    );
                    let gate = RevokeGate::new();
                    let handle = DirHandle::new(target.dir.clone(), stored.rights, gate.token());
                    env = env.bind(&mount_point, Arc::new(FsHandle::Dir(handle)));
                    active.push(ActiveMount {
                        id: stored.id,
                        mount_point,
                        guest_path,
                        display_name: stored.display_name,
                        is_directory,
                        rights: stored.rights,
                        dir: target.dir,
                        gate,
                        persist: Some(stored.persist),
                    });
                }
                Err(err) => {
                    tracing::warn!(
                        mount_id = %stored.id,
                        name = %stored.display_name,
                        "skipping unavailable persisted mount: {err}"
                    );
                }
            }
        }
        env
    }

    /// Mounts `target` into `ns` under `/mounts/<id>/...`.
    ///
    /// If `target.persist` matches an existing mount, reuses the exact same guest path and
    /// upgrades its rights (union) if the new grant is broader.
    pub fn mount(&self, ns: &Namespace, target: ExternalTarget) -> Result<MountedEntry, String> {
        let mut active = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let persist_key = target.persist.as_ref().map(PersistRef::canonical_key);

        if let Some(key) = &persist_key
            && let Some(existing) = active
                .iter_mut()
                .find(|e| e.persist.as_ref().map(PersistRef::canonical_key).as_deref() == Some(key))
        {
            let upgraded = union_rights(existing.rights, target.rights);
            if upgraded != existing.rights {
                existing.rights = upgraded;
                existing.dir = target.dir;
                let handle =
                    DirHandle::new(existing.dir.clone(), existing.rights, existing.gate.token());
                ns.bind(&existing.mount_point, Arc::new(FsHandle::Dir(handle)))
                    .map_err(|e| format!("failed to rebind upgraded mount: {e}"))?;
                self.upsert_persisted(StoredMount {
                    id: existing.id.clone(),
                    display_name: existing.display_name.clone(),
                    rights: existing.rights,
                    persist: existing.persist.clone().expect("matched persist key"),
                })?;
            }
            return Ok(existing.mounted_entry());
        }

        let id = match &persist_key {
            Some(key) => stable_mount_id(key),
            None => format!("t{}", self.next_ephemeral.fetch_add(1, Ordering::Relaxed)),
        };
        let is_directory = target.is_directory();
        let (mount_point, guest_path) =
            mount_paths(&id, &target.display_name, target.file_name.as_deref());
        let gate = RevokeGate::new();
        let handle = DirHandle::new(target.dir.clone(), target.rights, gate.token());
        ns.bind(&mount_point, Arc::new(FsHandle::Dir(handle)))
            .map_err(|e| format!("failed to bind external mount: {e}"))?;

        if let Some(persist) = target.persist.clone() {
            self.upsert_persisted(StoredMount {
                id: id.clone(),
                display_name: target.display_name.clone(),
                rights: target.rights,
                persist,
            })?;
        }

        let entry = ActiveMount {
            id,
            mount_point,
            guest_path,
            display_name: target.display_name,
            is_directory,
            rights: target.rights,
            dir: target.dir,
            gate,
            persist: target.persist,
        };
        let result = entry.mounted_entry();
        active.push(entry);
        Ok(result)
    }

    /// Lists all active external mounts for inspection/auditing.
    pub fn list(&self) -> Vec<MountRecord> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(ActiveMount::record)
            .collect()
    }

    /// Immediately revokes mount `id`: triggers its `RevokeGate` (invalidating all open file
    /// handles under it), unbinds it from `ns`, and removes it from persisted storage.
    pub fn revoke(&self, ns: &Namespace, id: &str) -> bool {
        let removed = {
            let mut active = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            active
                .iter()
                .position(|e| e.id == id)
                .map(|idx| active.remove(idx))
        };
        let Some(entry) = removed else {
            return false;
        };
        entry.gate.revoke();
        ns.unbind(&entry.mount_point);
        if entry.persist.is_some() {
            let mut persisted = self.persisted.lock().unwrap_or_else(|p| p.into_inner());
            persisted.retain(|s| s.id != id);
            if let Some(store) = &self.store {
                let _ = store.save(&persisted);
            }
        }
        true
    }

    fn upsert_persisted(&self, record: StoredMount) -> Result<(), String> {
        let mut persisted = self.persisted.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = persisted.iter_mut().find(|s| s.id == record.id) {
            *existing = record;
        } else {
            persisted.push(record);
        }
        if let Some(store) = &self.store {
            store.save(&persisted)?;
        }
        Ok(())
    }
}

fn rights_for(writable: bool) -> DirRights {
    if writable {
        DirRights::READ_WRITE
    } else {
        DirRights::READ_ONLY
    }
}

fn union_rights(a: DirRights, b: DirRights) -> DirRights {
    DirRights {
        read: a.read || b.read,
        write: a.write || b.write,
        mutate: a.mutate || b.mutate,
    }
}

fn mount_paths(id: &str, display_name: &str, file_name: Option<&str>) -> (String, String) {
    match file_name {
        Some(name) => (format!("/mounts/{id}"), format!("/mounts/{id}/{name}")),
        None => {
            let path = format!("/mounts/{id}/{display_name}");
            (path.clone(), path)
        }
    }
}

fn stable_mount_id(key: &str) -> String {
    // 64-bit FNV-1a truncated to 12 hex chars (48 bits) — deterministic and compact in paths.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn canonical_file_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    // For `save-file` targets that do not exist yet, canonicalize the parent directory so
    // deduplication matches once the file is created.
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use waos_kernel::Kernel;

    use super::*;
    use crate::OpenOptions;

    #[derive(Default)]
    struct MemoryMountStore {
        saved: Mutex<Vec<StoredMount>>,
    }

    impl MountStore for MemoryMountStore {
        fn load(&self) -> Vec<StoredMount> {
            self.saved.lock().unwrap().clone()
        }

        fn save(&self, mounts: &[StoredMount]) -> Result<(), String> {
            *self.saved.lock().unwrap() = mounts.to_vec();
            Ok(())
        }

        fn reopen(&self, stored: &StoredMount) -> Result<ExternalTarget, String> {
            match &stored.persist {
                PersistRef::HostPath {
                    path,
                    is_directory: true,
                } => ExternalTarget::host_dir(path, stored.rights.write).map_err(|e| e.to_string()),
                PersistRef::HostPath {
                    path,
                    is_directory: false,
                } => {
                    ExternalTarget::host_file(path, stored.rights.write).map_err(|e| e.to_string())
                }
                PersistRef::Opaque { scheme, id, .. } => {
                    Err(format!("opaque persist ref `{scheme}:{id}` unsupported"))
                }
            }
        }
    }

    #[tokio::test]
    async fn mount_table_dedups_upgrades_persists_restores_and_revokes() {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        std::fs::create_dir_all(&music).unwrap();
        let song = music.join("track.flac");
        std::fs::write(&song, b"audio-bytes").unwrap();

        let store = Arc::new(MemoryMountStore::default());
        let kernel = Kernel::new(tokio::runtime::Handle::current());

        // Session 1: mount read-only, then re-mount writable -> same path, upgraded rights.
        let table1 = MountTable::with_store(store.clone());
        let proc1 = kernel
            .root_job()
            .create_process("app-1", ProcessEnv::new())
            .unwrap();

        let ro_entry = table1
            .mount(
                proc1.namespace(),
                ExternalTarget::host_dir(&music, false).unwrap(),
            )
            .unwrap();
        assert!(ro_entry.is_directory);
        assert!(ro_entry.path.ends_with("/Music"));
        assert_eq!(table1.list().len(), 1);
        assert_eq!(table1.list()[0].rights, DirRights::READ_ONLY);

        let rw_entry = table1
            .mount(
                proc1.namespace(),
                ExternalTarget::host_dir(&music, true).unwrap(),
            )
            .unwrap();
        assert_eq!(rw_entry.id, ro_entry.id);
        assert_eq!(rw_entry.path, ro_entry.path);
        assert_eq!(table1.list().len(), 1);
        assert_eq!(table1.list()[0].rights, DirRights::READ_WRITE);

        // Session 2 (restart): fresh MountTable + ProcessEnv restores the exact same path.
        let table2 = MountTable::with_store(store.clone());
        let env2 = table2.restore_into(ProcessEnv::new());
        let proc2 = kernel.root_job().create_process("app-2", env2).unwrap();

        let restored = proc2
            .namespace()
            .get::<FsHandle>(&rw_entry.path)
            .expect("restored mount present");
        let FsHandle::Dir(dir) = restored.as_ref() else {
            panic!("expected dir");
        };
        assert_eq!(dir.rights(), DirRights::READ_WRITE);
        let FsHandle::File(open_song) = dir
            .open(
                "track.flac",
                OpenOptions {
                    read: true,
                    ..Default::default()
                },
                DirRights::READ_ONLY,
            )
            .await
            .unwrap()
        else {
            panic!("expected file");
        };
        assert_eq!(open_song.read(0, 32).await.unwrap(), b"audio-bytes");

        // Revoking immediately invalidates already-open files, unbinds namespace, and clears store.
        assert!(table2.revoke(proc2.namespace(), &rw_entry.id));
        assert!(open_song.read(0, 32).await.is_err());
        assert!(proc2.namespace().get::<FsHandle>(&rw_entry.path).is_none());
        assert!(table2.list().is_empty());
        assert!(store.load().is_empty());

        let _ = proc1.kill();
        let _ = proc2.kill();
    }
}
