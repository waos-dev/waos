//! Rights-checked, live-revocable filesystem capability handles.
//!
//! These are the canonical objects placed in a process's `HandleTable` and shared identically
//! across native Rust callers, Wasm bridges, and cross-process delegation.

use std::sync::Arc;

use waos_kernel::RevokeToken;

use crate::{BackendNode, DirBackend, Entry, FileBackend, FileError, Metadata, OpenOptions};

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

/// A directory capability with explicit rights and live revocation.
#[derive(Clone)]
pub struct Dir {
    inner: Arc<dyn DirBackend>,
    rights: DirRights,
    revoke: RevokeToken,
}

impl Dir {
    pub fn new(inner: Arc<dyn DirBackend>, rights: DirRights, revoke: RevokeToken) -> Self {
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

    /// Produces a strictly equal-or-weaker capability inheriting the same revocation token.
    pub fn attenuate(&self, rights: DirRights) -> Self {
        Self {
            inner: self.inner.clone(),
            rights: self.rights.intersect(rights),
            revoke: self.revoke.clone(),
        }
    }

    fn check_alive(&self) -> Result<(), FileError> {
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
    ) -> Result<FsNode, FileError> {
        self.check_alive()?;
        if requested.read && !self.rights.read {
            return Err(FileError::AccessDenied);
        }
        let needs_mutate =
            requested.write || requested.mutate || options.create || options.truncate;
        if needs_mutate && !self.rights.mutate {
            return Err(FileError::ReadOnlyFileSystem);
        }
        let node = self.inner.open(path, options).await?;
        Ok(match node {
            BackendNode::Directory(dir) => FsNode::Dir(Dir {
                inner: dir,
                rights: self.rights.intersect(requested),
                revoke: self.revoke.clone(),
            }),
            BackendNode::File(file) => FsNode::File(File {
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

    pub async fn rename_to(&self, from: &str, to_dir: &Dir, to: &str) -> Result<(), FileError> {
        self.check_mutate()?;
        to_dir.check_mutate()?;
        self.inner.rename_to(from, to_dir.inner.as_ref(), to).await
    }
}

/// A file capability with explicit rights and live revocation.
#[derive(Clone)]
pub struct File {
    inner: Arc<dyn FileBackend>,
    rights: FileRights,
    revoke: RevokeToken,
}

impl File {
    pub fn new(inner: Arc<dyn FileBackend>, rights: FileRights, revoke: RevokeToken) -> Self {
        Self {
            inner,
            rights,
            revoke,
        }
    }

    pub fn rights(&self) -> FileRights {
        self.rights
    }

    fn check_alive(&self) -> Result<(), FileError> {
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

/// Unified filesystem capability stored in `HandleTable` (identical for native & Wasm).
#[derive(Clone)]
pub enum FsNode {
    Dir(Dir),
    File(File),
}

impl FsNode {
    pub fn as_dir(&self) -> Result<&Dir, FileError> {
        match self {
            FsNode::Dir(dir) => Ok(dir),
            FsNode::File(_) => Err(FileError::NotDirectory),
        }
    }

    pub fn as_file(&self) -> Result<&File, FileError> {
        match self {
            FsNode::File(file) => Ok(file),
            FsNode::Dir(_) => Err(FileError::IsDirectory),
        }
    }

    pub async fn stat(&self) -> Result<Metadata, FileError> {
        match self {
            FsNode::Dir(dir) => dir.stat(".", true).await,
            FsNode::File(file) => file.stat().await,
        }
    }
}
