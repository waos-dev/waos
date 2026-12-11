//! Host directory implementation backed by `cap-std`.
//!
//! `cap-std` confines every path resolution inside the opened directory handle so neither `..`
//! nor symlinks can escape. Blocking host calls run on Tokio's blocking thread pool.

use std::any::Any;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, FileType};
use rustix::io::Errno;
use waos_kernel::Namespace;

use crate::host_file::HostFile;
use crate::watch::watch_host_dir;
use crate::{
    DirHandle, DirWatch, Directory, Entry, FileError, FsHandle, Kind, Metadata, Node, OpenOptions,
    SingleFileDir,
};

#[derive(Clone)]
pub struct HostDirectory {
    dir: Arc<Dir>,
    root: Option<PathBuf>,
}

impl HostDirectory {
    pub fn open(path: impl AsRef<Path>) -> io::Result<HostDirectory> {
        let path = path.as_ref();
        let dir = Dir::open_ambient_dir(path, ambient_authority())?;
        let root = std::fs::canonicalize(path).ok();
        Ok(HostDirectory {
            dir: Arc::new(dir),
            root,
        })
    }

    /// Resolves a relative path within this host directory to a confined canonical host path.
    pub(crate) fn resolve_relative(&self, rel: &str) -> Result<Option<PathBuf>, FileError> {
        let Some(root) = self.root.as_ref() else {
            return Ok(None);
        };
        let candidate = if rel.is_empty() || rel == "." {
            root.clone()
        } else {
            let mut joined = root.clone();
            for comp in Path::new(rel).components() {
                match comp {
                    Component::CurDir => {}
                    Component::Normal(seg) => joined.push(seg),
                    _ => return Err(FileError::AccessDenied),
                }
            }
            joined
        };
        let canonical = std::fs::canonicalize(&candidate).map_err(FileError::from)?;
        if !canonical.starts_with(root) {
            return Err(FileError::AccessDenied);
        }
        Ok(Some(canonical))
    }

    async fn on_host<R: Send + 'static>(
        &self,
        call: impl FnOnce(&Dir) -> io::Result<R> + Send + 'static,
    ) -> Result<R, FileError> {
        let dir = self.dir.clone();
        on_blocking_thread(move || call(&dir)).await
    }
}

#[async_trait]
impl Directory for HostDirectory {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let rel = path.to_owned();
        let opened = self
            .on_host(move |dir| open_in_dir(dir, &rel, options))
            .await?;
        Ok(match opened {
            Opened::Directory(dir) => {
                let child_root = self
                    .root
                    .as_ref()
                    .and_then(|base| std::fs::canonicalize(base.join(path)).ok());
                Node::Directory(Arc::new(HostDirectory {
                    dir: Arc::new(dir),
                    root: child_root,
                }))
            }
            Opened::File(file) => Node::File(Arc::new(HostFile::new(file))),
        })
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        self.on_host(read_dir_entries).await
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        let path = path.to_owned();
        self.on_host(move |dir| stat_in_dir(dir, &path, follow_links))
            .await
    }

    async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        let path = path.to_owned();
        self.on_host(move |dir| dir.create_dir(&path)).await
    }

    async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        let path = path.to_owned();
        self.on_host(move |dir| dir.remove_dir(&path)).await
    }

    async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        let path = path.to_owned();
        self.on_host(move |dir| dir.remove_file(&path)).await
    }

    async fn rename_to(
        &self,
        from: &str,
        to_dir: &dyn Directory,
        to: &str,
    ) -> Result<(), FileError> {
        let Some(target) = to_dir.as_any().downcast_ref::<HostDirectory>() else {
            return Err(FileError::CrossDevice);
        };
        let from_dir = self.dir.clone();
        let target_dir = target.dir.clone();
        let (from, to) = (from.to_owned(), to.to_owned());
        on_blocking_thread(move || from_dir.rename(&from, &target_dir, &to)).await
    }

    async fn read_link(&self, path: &str) -> Result<String, FileError> {
        let path = path.to_owned();
        let target = self
            .on_host(move |dir| dir.read_link_contents(&path))
            .await?;
        if target.is_absolute() {
            return Err(FileError::AccessDenied);
        }
        target
            .into_os_string()
            .into_string()
            .map_err(|_| FileError::Invalid)
    }

    async fn watch(&self, recursive: bool, latency: Duration) -> Result<DirWatch, FileError> {
        let Some(root) = self.root.clone() else {
            return Err(FileError::Unsupported);
        };
        watch_host_dir(root, recursive, latency)
    }
}

/// Resolves an absolute guest path in `ns` to its backing host filesystem path by downcasting
/// the covering mount to [`HostDirectory`] or [`SingleFileDir`], enforcing directory read rights,
/// live revocation, and mount confinement.
///
/// Returns `Ok(None)` when the covering mount is a virtual (non-host) directory.
pub fn resolve_host_path(ns: &Namespace, guest_path: &str) -> Result<Option<PathBuf>, FileError> {
    let normalized = normalize_guest_path(guest_path)?;
    let mut best: Option<(usize, DirHandle, String)> = None;
    for (mount_path, node) in ns.entries_under::<FsHandle>("/") {
        let FsHandle::Dir(dir) = node.as_ref() else {
            continue;
        };
        let Some(rel) = relative_under_mount(&normalized, &mount_path) else {
            continue;
        };
        let mount_len = mount_path.len();
        if best.as_ref().is_none_or(|(len, _, _)| mount_len >= *len) {
            best = Some((mount_len, dir.clone(), rel.to_owned()));
        }
    }
    let Some((_, dir, rel)) = best else {
        return Err(FileError::NotFound);
    };
    let inner = dir.readable_inner()?;
    if let Some(host_dir) = inner.as_any().downcast_ref::<HostDirectory>() {
        host_dir.resolve_relative(&rel)
    } else if let Some(single) = inner.as_any().downcast_ref::<SingleFileDir>() {
        single.resolve_host_path(&rel)
    } else {
        Ok(None)
    }
}

fn normalize_guest_path(guest_path: &str) -> Result<String, FileError> {
    if !guest_path.starts_with('/') {
        return Err(FileError::Invalid);
    }
    let mut parts: Vec<&str> = Vec::new();
    for comp in Path::new(guest_path).components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or(FileError::Invalid)?;
                parts.push(s);
            }
            Component::Prefix(_) => return Err(FileError::Invalid),
        }
    }
    if parts.is_empty() {
        Ok("/".to_owned())
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
}

fn relative_under_mount<'a>(normalized: &'a str, mount_path: &str) -> Option<&'a str> {
    let mount = mount_path.trim_end_matches('/');
    if mount.is_empty() {
        return Some(normalized.trim_start_matches('/'));
    }
    if normalized == mount {
        return Some("");
    }
    normalized
        .strip_prefix(mount)
        .and_then(|rest| rest.strip_prefix('/'))
}

pub(crate) fn is_loop(error: &io::Error) -> bool {
    Errno::from_io_error(error) == Some(Errno::LOOP)
}

pub(crate) async fn on_blocking_thread<R: Send + 'static>(
    call: impl FnOnce() -> io::Result<R> + Send + 'static,
) -> Result<R, FileError> {
    match tokio::task::spawn_blocking(call).await {
        Ok(result) => Ok(result?),
        Err(error) => Err(FileError::Io(error.to_string())),
    }
}

pub(crate) fn metadata_of(metadata: &cap_std::fs::Metadata) -> Metadata {
    Metadata {
        kind: kind_of(metadata.file_type()),
        size: metadata.len(),
        links: metadata.nlink(),
        accessed: metadata.accessed().ok().map(|t| t.into_std()),
        modified: metadata.modified().ok().map(|t| t.into_std()),
        identity: (metadata.dev(), metadata.ino()),
    }
}

pub(crate) enum Opened {
    Directory(Dir),
    File(cap_std::fs::File),
}

pub(crate) fn open_in_dir(dir: &Dir, path: &str, options: OpenOptions) -> io::Result<Opened> {
    if options.create && options.directory {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if options.create && options.exclusive {
        return Ok(Opened::File(dir.open_with(path, &host_options(options))?));
    }
    let found = lookup_metadata(dir, path, options.follow_links);
    open_from_lookup(dir, path, options, found)
}

fn open_from_lookup(
    dir: &Dir,
    path: &str,
    options: OpenOptions,
    found: io::Result<cap_std::fs::Metadata>,
) -> io::Result<Opened> {
    match found {
        Ok(meta) if meta.is_dir() => open_existing_dir(dir, path, options),
        Ok(meta) if meta.file_type().is_symlink() => Err(Errno::LOOP.into()),
        Ok(_) if options.directory => Err(io::ErrorKind::NotADirectory.into()),
        Ok(_) => Ok(Opened::File(dir.open_with(path, &host_options(options))?)),
        Err(err) if err.kind() == io::ErrorKind::NotFound && options.create => {
            Ok(Opened::File(dir.open_with(path, &host_options(options))?))
        }
        Err(err) => Err(err),
    }
}

fn open_existing_dir(dir: &Dir, path: &str, options: OpenOptions) -> io::Result<Opened> {
    if options.write {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    let opened = if options.follow_links {
        dir.open_dir(path)?
    } else {
        dir.open_dir_nofollow(path)?
    };
    Ok(Opened::Directory(opened))
}

fn lookup_metadata(dir: &Dir, path: &str, follow_links: bool) -> io::Result<cap_std::fs::Metadata> {
    if follow_links {
        dir.metadata(path)
    } else {
        dir.symlink_metadata(path)
    }
}

pub(crate) fn stat_in_dir(dir: &Dir, path: &str, follow_links: bool) -> io::Result<Metadata> {
    let meta = lookup_metadata(dir, path, follow_links)?;
    Ok(metadata_of(&meta))
}

fn read_dir_entries(dir: &Dir) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in dir.entries()? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            entries.push(Entry {
                name,
                kind: kind_of(entry.file_type()?),
            });
        }
    }
    Ok(entries)
}

fn host_options(options: OpenOptions) -> cap_std::fs::OpenOptions {
    let writes = options.write || options.create || options.truncate;
    let mut host = cap_std::fs::OpenOptions::new();
    host.read(options.read || !writes)
        .write(writes)
        .truncate(options.truncate)
        .create(options.create && !options.exclusive)
        .create_new(options.create && options.exclusive);
    host.follow(if options.follow_links {
        FollowSymlinks::Yes
    } else {
        FollowSymlinks::No
    });
    host
}

fn kind_of(file_type: FileType) -> Kind {
    if file_type.is_dir() {
        Kind::Directory
    } else if file_type.is_file() {
        Kind::File
    } else if file_type.is_symlink() {
        Kind::Link
    } else {
        Kind::Other
    }
}
