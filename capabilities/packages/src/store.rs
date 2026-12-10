//! Package storage traits and implementations (`DirPackageStore`, `ScopedPackageStore`).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{BackendNode, DirBackend, FileError, Kind, OpenOptions};
use waos_kernel::RevokeToken;

use crate::manifest::MANIFEST_FILE;
use crate::{PackageError, PackageManifest};

const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// A resolved installed package: its manifest and its own read-only root directory.
#[derive(Clone)]
pub struct Package {
    pub manifest: PackageManifest,
    pub root: Arc<dyn DirBackend>,
}

/// Abstract read-only package store (directory-backed today, content-addressed or remote later).
#[async_trait]
pub trait PackageStore: Send + Sync + 'static {
    async fn list(&self) -> Result<Vec<PackageManifest>, PackageError>;
    async fn get(&self, id: &str) -> Result<Package, PackageError>;
}

/// DirBackend-backed package store where each direct subdirectory `<id>/` contains `manifest.toml`.
pub struct DirPackageStore {
    root: Arc<dyn DirBackend>,
}

impl DirPackageStore {
    pub fn new(root: Arc<dyn DirBackend>) -> Self {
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
            if entry.kind != Kind::Directory {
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
        validate_package_id(id)?;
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

fn validate_package_id(id: &str) -> Result<(), PackageError> {
    if id.is_empty() || id.contains('/') || id == "." || id == ".." {
        return Err(PackageError::NotFound(id.to_owned()));
    }
    Ok(())
}

async fn open_package_dir(
    root: &Arc<dyn DirBackend>,
    id: &str,
) -> Result<Arc<dyn DirBackend>, PackageError> {
    let opts = OpenOptions {
        read: true,
        directory: true,
        ..Default::default()
    };
    match root.open(id, opts).await {
        Ok(BackendNode::Directory(dir)) => Ok(dir),
        Ok(BackendNode::File(_)) | Err(FileError::NotFound) | Err(FileError::NotDirectory) => {
            Err(PackageError::NotFound(id.to_owned()))
        }
        Err(err) => Err(PackageError::Io(err.to_string())),
    }
}

async fn read_manifest(dir: &Arc<dyn DirBackend>) -> Result<PackageManifest, PackageError> {
    let opts = OpenOptions {
        read: true,
        ..Default::default()
    };
    let BackendNode::File(file) = dir.open(MANIFEST_FILE, opts).await.map_err(|e| {
        PackageError::InvalidManifest(format!("failed to open {MANIFEST_FILE}: {e}"))
    })?
    else {
        return Err(PackageError::InvalidManifest(format!(
            "{MANIFEST_FILE} is not a file"
        )));
    };
    let bytes = file
        .read(0, MAX_MANIFEST_BYTES)
        .await
        .map_err(|e| PackageError::Io(e.to_string()))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| PackageError::InvalidManifest(format!("non-UTF8 manifest: {e}")))?;
    PackageManifest::parse(&text)
}
