//! Package storage traits and implementations (`DirPackageStore`, `ScopedPackageStore`).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{Directory, FileError, Kind, Node, OpenOptions};
use waos_kernel::RevokeToken;

use crate::manifest::{MANIFEST_FILE, MAX_PACKAGE_ID_SEGMENTS, validate_package_id};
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

/// Resolves an installed package by exact canonical `id`, or (for short names without `/` or `.`)
/// by unique `effective_slug()` or exposed command name.
pub async fn resolve_installed_package(
    store: &dyn PackageStore,
    query: &str,
) -> Result<Package, PackageError> {
    match store.get(query).await {
        Ok(pkg) => return Ok(pkg),
        Err(PackageError::NotFound(_)) if !query.contains('/') && !query.contains('.') => {}
        Err(err) => return Err(err),
    }

    let installed = store.list().await?;
    let matches: Vec<&PackageManifest> = installed
        .iter()
        .filter(|m| m.effective_slug() == query || m.command_names().iter().any(|c| c == query))
        .collect();
    match matches.as_slice() {
        [only] => store.get(&only.id).await,
        [] => Err(PackageError::NotFound(query.to_owned())),
        many => Err(PackageError::Ambiguous {
            query: query.to_owned(),
            candidates: many.iter().map(|m| m.id.clone()).collect(),
        }),
    }
}

/// Directory-backed package store where each `<id>/` directory (flat or nested Go-style path such
/// as `waos.app/ripgrep/` or `github.com/alice/notes/`) contains `manifest.toml`.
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
        let mut manifests = Vec::new();
        collect_installed_manifests(&self.root, "", 0, &mut manifests).await?;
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

fn collect_installed_manifests<'a>(
    dir: &'a Arc<dyn Directory>,
    prefix: &'a str,
    depth: usize,
    out: &'a mut Vec<PackageManifest>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), PackageError>> + Send + 'a>> {
    Box::pin(async move {
        if depth >= MAX_PACKAGE_ID_SEGMENTS {
            return Ok(());
        }
        let entries = dir
            .entries()
            .await
            .map_err(|e| PackageError::Io(e.to_string()))?;

        let dir_opts = OpenOptions {
            read: true,
            directory: true,
            ..Default::default()
        };
        for entry in entries {
            if entry.kind != Kind::Directory || entry.name.starts_with('.') {
                continue;
            }
            let rel = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{prefix}/{}", entry.name)
            };
            let Ok(Node::Directory(sub)) = dir.open(&entry.name, dir_opts).await else {
                continue;
            };
            match read_manifest(&sub).await {
                Ok(manifest) if manifest.id == rel => {
                    out.push(manifest);
                }
                Ok(_) => {
                    // Mismatched manifest id: ignore corrupt/stray package folder.
                }
                Err(_) => {
                    // Intermediate namespace directory (e.g. `waos.app/` or `github.com/alice/`).
                    collect_installed_manifests(&sub, &rel, depth + 1, out).await?;
                }
            }
        }
        Ok(())
    })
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
    let mut current = root.clone();
    for seg in id.split('/') {
        match current.open(seg, opts).await {
            Ok(Node::Directory(dir)) => current = dir,
            Ok(Node::File(_)) | Err(FileError::NotFound) | Err(FileError::NotDirectory) => {
                return Err(PackageError::NotFound(id.to_owned()));
            }
            Err(err) => return Err(PackageError::Io(err.to_string())),
        }
    }
    Ok(current)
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
