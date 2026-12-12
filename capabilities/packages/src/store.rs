//! Package storage traits and implementations (`DirPackageStore`, `ScopedPackageStore`).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{Directory, FileError, Kind, Node, OpenOptions};
use waos_kernel::RevokeToken;

use crate::manifest::{MANIFEST_FILE, validate_package_id};
use crate::{PackageError, PackageManifest};

const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_ICON_BYTES: usize = 4 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// A resolved installed package: its manifest and its own read-only root directory.
#[derive(Clone)]
pub struct Package {
    pub manifest: PackageManifest,
    pub root: Arc<dyn Directory>,
}

impl Package {
    /// Reads the package's declared icon file bytes from `self.root`, if `manifest.icon` is set.
    pub async fn read_icon(&self) -> Result<Option<Vec<u8>>, PackageError> {
        let Some(icon_path) = &self.manifest.icon else {
            return Ok(None);
        };
        let bytes = read_package_file(&self.root, icon_path, MAX_ICON_BYTES).await?;
        Ok(Some(bytes))
    }
}

/// Abstract read-only package store (directory-backed today, content-addressed or remote later).
#[async_trait]
pub trait PackageStore: Send + Sync + 'static {
    async fn list(&self) -> Result<Vec<PackageManifest>, PackageError>;
    async fn get(&self, id: &str) -> Result<Package, PackageError>;
}

/// Directory-backed package store where each direct subdirectory `<id>/` contains `manifest.toml`.
pub struct DirPackageStore {
    root: Arc<dyn Directory>,
}

impl DirPackageStore {
    pub fn new(root: Arc<dyn Directory>) -> Self {
        Self { root }
    }
}

#[async_trait]
impl PackageStore for DirPackageStore {
    async fn list(&self) -> Result<Vec<PackageManifest>, PackageError> {
        let entries = self
            .root
            .entries()
            .await
            .map_err(|e| PackageError::Io(e.to_string()))?;

        let mut manifests = Vec::new();
        for entry in entries {
            if entry.kind != Kind::Directory || entry.name.starts_with('.') {
                continue;
            }
            if let Ok(pkg) = self.get(&entry.name).await {
                manifests.push(pkg.manifest);
            }
        }
        manifests.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(manifests)
    }

    async fn get(&self, id: &str) -> Result<Package, PackageError> {
        if validate_package_id(id).is_err() {
            return Err(PackageError::NotFound(id.to_owned()));
        }
        let dir = open_package_dir(&self.root, id).await?;
        let manifest = read_manifest(&dir).await?;
        if manifest.id != id {
            return Err(PackageError::InvalidManifest(format!(
                "directory `{id}` has mismatched manifest id `{}`",
                manifest.id
            )));
        }
        Ok(Package {
            manifest,
            root: dir,
        })
    }
}

/// Scope & live-revocation decorator over any `PackageStore`.
/// - `allow: None` exposes all packages in `inner` (e.g. for launchers or shells).
/// - `allow: Some(set)` exposes only the listed package IDs.
pub struct ScopedPackageStore {
    inner: Arc<dyn PackageStore>,
    allow: Option<HashSet<String>>,
    revoke: RevokeToken,
}

impl ScopedPackageStore {
    pub fn all(inner: Arc<dyn PackageStore>, revoke: RevokeToken) -> Self {
        Self {
            inner,
            allow: None,
            revoke,
        }
    }

    pub fn allowlist(
        inner: Arc<dyn PackageStore>,
        allowed_ids: impl IntoIterator<Item = String>,
        revoke: RevokeToken,
    ) -> Self {
        Self {
            inner,
            allow: Some(allowed_ids.into_iter().collect()),
            revoke,
        }
    }

    fn check_alive(&self) -> Result<(), PackageError> {
        if self.revoke.is_revoked() {
            Err(PackageError::Revoked)
        } else {
            Ok(())
        }
    }

    fn is_allowed(&self, id: &str) -> bool {
        self.allow.as_ref().is_none_or(|set| set.contains(id))
    }
}

#[async_trait]
impl PackageStore for ScopedPackageStore {
    async fn list(&self) -> Result<Vec<PackageManifest>, PackageError> {
        self.check_alive()?;
        let all = self.inner.list().await?;
        Ok(all.into_iter().filter(|m| self.is_allowed(&m.id)).collect())
    }

    async fn get(&self, id: &str) -> Result<Package, PackageError> {
        self.check_alive()?;
        if !self.is_allowed(id) {
            return Err(PackageError::NotFound(id.to_owned()));
        }
        self.inner.get(id).await
    }
}

async fn open_package_dir(
    root: &Arc<dyn Directory>,
    id: &str,
) -> Result<Arc<dyn Directory>, PackageError> {
    let opts = OpenOptions {
        read: true,
        directory: true,
        ..Default::default()
    };
    match root.open(id, opts).await {
        Ok(Node::Directory(dir)) => Ok(dir),
        Ok(Node::File(_)) | Err(FileError::NotFound) | Err(FileError::NotDirectory) => {
            Err(PackageError::NotFound(id.to_owned()))
        }
        Err(err) => Err(PackageError::Io(err.to_string())),
    }
}

async fn read_manifest(dir: &Arc<dyn Directory>) -> Result<PackageManifest, PackageError> {
    let bytes = read_package_file(dir, MANIFEST_FILE, MAX_MANIFEST_BYTES)
        .await
        .map_err(|err| match err {
            PackageError::NotFound(_) => {
                PackageError::InvalidManifest(format!("missing {MANIFEST_FILE}"))
            }
            other => other,
        })?;
    let text = String::from_utf8(bytes)
        .map_err(|e| PackageError::InvalidManifest(format!("non-UTF8 manifest: {e}")))?;
    PackageManifest::parse(&text)
}

async fn read_package_file(
    root: &Arc<dyn Directory>,
    rel_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, PackageError> {
    let segments: Vec<&str> = rel_path.split('/').collect();
    let (file_name, dirs) = segments
        .split_last()
        .ok_or_else(|| PackageError::InvalidManifest(format!("empty path `{rel_path}`")))?;

    let mut current = root.clone();
    let dir_opts = OpenOptions {
        read: true,
        directory: true,
        ..Default::default()
    };
    for &seg in dirs {
        match current.open(seg, dir_opts).await {
            Ok(Node::Directory(sub)) => current = sub,
            Ok(Node::File(_)) | Err(FileError::NotFound) | Err(FileError::NotDirectory) => {
                return Err(PackageError::NotFound(rel_path.to_owned()));
            }
            Err(err) => return Err(PackageError::Io(err.to_string())),
        }
    }

    let file_opts = OpenOptions {
        read: true,
        ..Default::default()
    };
    let file = match current.open(file_name, file_opts).await {
        Ok(Node::File(f)) => f,
        Ok(Node::Directory(_)) | Err(FileError::NotFound) | Err(FileError::IsDirectory) => {
            return Err(PackageError::NotFound(rel_path.to_owned()));
        }
        Err(err) => return Err(PackageError::Io(err.to_string())),
    };

    let mut out = Vec::new();
    let mut offset: u64 = 0;
    loop {
        let remaining = max_bytes.saturating_sub(out.len());
        let to_read = remaining.min(READ_CHUNK_BYTES);
        if to_read == 0 {
            let probe = file
                .read(offset, 1)
                .await
                .map_err(|e| PackageError::Io(e.to_string()))?;
            if !probe.is_empty() {
                return Err(PackageError::Io(format!(
                    "package file `{rel_path}` exceeds {max_bytes} byte limit"
                )));
            }
            break;
        }
        let chunk = file
            .read(offset, to_read)
            .await
            .map_err(|e| PackageError::Io(e.to_string()))?;
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}
