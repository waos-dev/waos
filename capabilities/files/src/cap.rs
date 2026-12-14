//! Rights-checked, live-revocable filesystem capability handles.
//!
//! These are the canonical objects placed in a process's `HandleTable` and shared identically
//! across native Rust callers, Wasm bridges, and cross-process delegation.

use std::sync::Arc;
use std::time::Duration;

use waos_kernel::RevokeToken;

use crate::{DirWatch, Directory, Entry, File, FileError, Metadata, Node, OpenOptions};

/// Rights held on a directory capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirRights {
    pub read: bool,
    pub write: bool,
    pub mutate: bool,
}

impl DirRights {
    pub const READ_ONLY: Self = Self {
        read: true,
        write: false,
        mutate: false,
    };

    pub const READ_WRITE: Self = Self {
        read: true,
        write: true,
        mutate: true,
    };

    pub fn intersect(self, other: Self) -> Self {
        Self {
            read: self.read && other.read,
            write: self.write && other.write,
            mutate: self.mutate && other.mutate,
        }
    }
}

/// Rights held on an open file capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileRights {
    pub read: bool,
    pub write: bool,
}

impl FileRights {
    pub const READ_ONLY: Self = Self {
        read: true,
        write: false,
    };

    pub const READ_WRITE: Self = Self {
        read: true,
        write: true,
    };

    pub fn intersect(self, other: Self) -> Self {
        Self {
            read: self.read && other.read,
            write: self.write && other.write,
        }
    }
}

/// A directory capability handle with explicit rights and live revocation.
#[derive(Clone)]
pub struct DirHandle {
    inner: Arc<dyn Directory>,
    rights: DirRights,
    revoke: RevokeToken,
}

impl DirHandle {
    pub fn new(inner: Arc<dyn Directory>, rights: DirRights, revoke: RevokeToken) -> Self {
        Self {
            inner,
            rights,
            revoke,
        }
    }

    pub fn rights(&self) -> DirRights {
        self.rights
    }

    pub fn revoke_token(&self) -> &RevokeToken {
        &self.revoke
    }

    /// Downcasts the underlying [`Directory`] implementation when its concrete type is known.
    pub fn downcast_inner<T: 'static>(&self) -> Option<&T> {
        self.inner.as_any().downcast_ref::<T>()
    }

    /// Produces a strictly equal-or-weaker capability inheriting the same revocation token.
    pub fn restrict(&self, rights: DirRights) -> Self {
        Self {
            inner: self.inner.clone(),
            rights: self.rights.intersect(rights),
            revoke: self.revoke.clone(),
        }
    }

    pub fn check_alive(&self) -> Result<(), FileError> {
        if self.revoke.is_revoked() {
            Err(FileError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn check_read(&self) -> Result<(), FileError> {
        self.check_alive()?;
        if !self.rights.read {
            return Err(FileError::AccessDenied);
        }
        Ok(())
    }

    fn check_mutate(&self) -> Result<(), FileError> {
        self.check_alive()?;
        if !self.rights.mutate {
            return Err(FileError::ReadOnlyFileSystem);
        }
        Ok(())
    }

    pub async fn open(
        &self,
        path: &str,
        options: OpenOptions,
        requested: DirRights,
    ) -> Result<FsHandle, FileError> {
        self.check_alive()?;
        if requested.read && !self.rights.read {
            return Err(FileError::AccessDenied);
        }
        let needs_mutate = requested.write
            || requested.mutate
            || options.write
            || options.create
            || options.truncate;
        if needs_mutate && !self.rights.mutate {
            return Err(FileError::ReadOnlyFileSystem);
        }
        let node = self.inner.open(path, options).await?;
        Ok(match node {
            Node::Directory(dir) => FsHandle::Dir(DirHandle {
                inner: dir,
                rights: self.rights.intersect(requested),
                revoke: self.revoke.clone(),
            }),
            Node::File(file) => FsHandle::File(FileHandle {
                inner: file,
                rights: FileRights {
                    read: requested.read && self.rights.read,
                    write: requested.write && self.rights.mutate,
                },
                revoke: self.revoke.clone(),
            }),
        })
    }

    pub async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        self.check_read()?;
        self.inner.entries().await
    }

    pub async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        self.check_read()?;
        self.inner.stat(path, follow_links).await
    }

    pub async fn read_link(&self, path: &str) -> Result<String, FileError> {
        self.check_read()?;
        self.inner.read_link(path).await
    }

    pub async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        self.check_mutate()?;
        self.inner.create_directory(path).await
    }

    pub async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        self.check_mutate()?;
        self.inner.remove_directory(path).await
    }

    pub async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        self.check_mutate()?;
        self.inner.remove_file(path).await
    }

    pub async fn rename_to(
        &self,
        from: &str,
        to_dir: &DirHandle,
        to: &str,
    ) -> Result<(), FileError> {
        self.check_mutate()?;
        to_dir.check_mutate()?;
        self.inner.rename_to(from, to_dir.inner.as_ref(), to).await
    }

    pub(crate) fn readable_inner(&self) -> Result<&dyn Directory, FileError> {
        self.check_read()?;
        Ok(self.inner.as_ref())
    }

    /// Watches this directory for changes until the returned [`DirWatch`] is dropped or this
    /// handle is revoked.
    pub async fn watch(&self, recursive: bool, latency: Duration) -> Result<DirWatch, FileError> {
        self.check_read()?;
        let watch = self.inner.watch(recursive, latency).await?;
        Ok(watch.with_revoke(self.revoke.clone()))
    }
}

/// A file capability handle with explicit rights and live revocation.
#[derive(Clone)]
pub struct FileHandle {
    inner: Arc<dyn File>,
    rights: FileRights,
    revoke: RevokeToken,
}

impl FileHandle {
    pub fn new(inner: Arc<dyn File>, rights: FileRights, revoke: RevokeToken) -> Self {
        Self {
            inner,
            rights,
            revoke,
        }
    }

    pub fn rights(&self) -> FileRights {
        self.rights
    }

    /// Produces a strictly equal-or-weaker file capability inheriting the same revocation token.
    pub fn restrict(&self, rights: FileRights) -> Self {
        Self {
            inner: self.inner.clone(),
            rights: self.rights.intersect(rights),
            revoke: self.revoke.clone(),
        }
    }

    pub fn check_alive(&self) -> Result<(), FileError> {
        if self.revoke.is_revoked() {
            Err(FileError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn check_read(&self) -> Result<(), FileError> {
        self.check_alive()?;
        if !self.rights.read {
            return Err(FileError::AccessDenied);
        }
        Ok(())
    }

    pub fn check_write(&self) -> Result<(), FileError> {
        self.check_alive()?;
        if !self.rights.write {
            return Err(FileError::AccessDenied);
        }
        Ok(())
    }

    pub async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        self.check_read()?;
        self.inner.read(offset, length).await
    }

    pub async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        self.check_write()?;
        self.inner.write(offset, bytes).await
    }

    pub async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        self.check_write()?;
        self.inner.append(bytes).await
    }

    pub async fn stat(&self) -> Result<Metadata, FileError> {
        self.check_alive()?;
        self.inner.stat().await
    }

    pub async fn set_size(&self, size: u64) -> Result<(), FileError> {
        self.check_write()?;
        self.inner.set_size(size).await
    }

    pub async fn sync(&self) -> Result<(), FileError> {
        self.check_alive()?;
        self.inner.sync().await
    }
}

/// Unified filesystem capability handle stored in `HandleTable` (identical for native & Wasm).
#[derive(Clone)]
pub enum FsHandle {
    Dir(DirHandle),
    File(FileHandle),
}

impl FsHandle {
    pub fn as_dir(&self) -> Result<&DirHandle, FileError> {
        match self {
            FsHandle::Dir(dir) => Ok(dir),
            FsHandle::File(_) => Err(FileError::NotDirectory),
        }
    }

    pub fn as_file(&self) -> Result<&FileHandle, FileError> {
        match self {
            FsHandle::File(file) => Ok(file),
            FsHandle::Dir(_) => Err(FileError::IsDirectory),
        }
    }

    pub async fn stat(&self) -> Result<Metadata, FileError> {
        match self {
            FsHandle::Dir(dir) => dir.stat(".", true).await,
            FsHandle::File(file) => file.stat().await,
        }
    }
}
