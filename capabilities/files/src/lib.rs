//! Capability-based filesystem abstraction.
//!
//! Two layers:
//! 1. Underlying resource traits (`Directory`, `File`): implemented by `HostDirectory`,
//!    `PackageBinDir`, in-memory stores, or remote RPC proxies.
//! 2. Rights-checked capability handles (`DirHandle`, `FileHandle`, `FsHandle`): enforce monotonic
//!    rights attenuation and live revocation (`RevokeToken`) uniformly for native Rust and Wasm
//!    callers.

mod cap;
mod host;
mod host_file;
mod mounts;
mod single_file;
mod watch;

use std::any::Any;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

pub use cap::{DirHandle, DirRights, FileHandle, FileRights, FsHandle};
pub use host::HostDirectory;
pub use mounts::{
    ExternalTarget, MountRecord, MountStore, MountTable, MountedEntry, PersistRef, SERVICE_MOUNTS,
    StoredMount,
};
pub use single_file::SingleFileDir;
pub use watch::{DirWatch, FileChange};

/// Underlying implementation of a confined directory.
#[async_trait]
pub trait Directory: Send + Sync + 'static {
    fn as_any(&self) -> &dyn Any;

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError>;
    async fn entries(&self) -> Result<Vec<Entry>, FileError>;
    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError>;
    async fn create_directory(&self, path: &str) -> Result<(), FileError>;
    async fn remove_directory(&self, path: &str) -> Result<(), FileError>;
    async fn remove_file(&self, path: &str) -> Result<(), FileError>;
    /// Renames `from` (in `self`) to `to` (in `to_dir`). Implementations return
    /// `FileError::CrossDevice` if `to_dir` is not on a compatible filesystem.
    async fn rename_to(
        &self,
        from: &str,
        to_dir: &dyn Directory,
        to: &str,
    ) -> Result<(), FileError>;

    /// Watches this directory for changes, batching events over `latency`.
    async fn watch(&self, _recursive: bool, _latency: Duration) -> Result<DirWatch, FileError> {
        Err(FileError::Unsupported)
    }
}

/// Underlying implementation of a file (positional, stateless reads/writes).
#[async_trait]
pub trait File: Send + Sync + 'static {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError>;
    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError>;
    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError>;
    async fn stat(&self) -> Result<Metadata, FileError>;
    async fn set_size(&self, size: u64) -> Result<(), FileError>;
    async fn sync(&self) -> Result<(), FileError> {
        Ok(())
    }
}

#[derive(Clone)]
pub enum Node {
    Directory(Arc<dyn Directory>),
    File(Arc<dyn File>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenOptions {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    pub directory: bool,
    pub follow_links: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub kind: Kind,
    pub size: u64,
    pub links: u64,
    pub accessed: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub identity: (u64, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    NotFound,
    Exists,
    NotDirectory,
    IsDirectory,
    NotEmpty,
    AccessDenied,
    Revoked,
    Invalid,
    NameTooLong,
    Loop,
    FileTooLarge,
    StorageFull,
    ReadOnlyFileSystem,
    Busy,
    CrossDevice,
    Unsupported,
    Io(String),
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> FileError {
        if host::is_loop(&error) {
            return FileError::Loop;
        }
        match error.kind() {
            io::ErrorKind::NotFound => FileError::NotFound,
            io::ErrorKind::AlreadyExists => FileError::Exists,
            io::ErrorKind::NotADirectory => FileError::NotDirectory,
            io::ErrorKind::IsADirectory => FileError::IsDirectory,
            io::ErrorKind::DirectoryNotEmpty => FileError::NotEmpty,
            io::ErrorKind::PermissionDenied => FileError::AccessDenied,
            io::ErrorKind::InvalidInput => FileError::Invalid,
            io::ErrorKind::InvalidFilename => FileError::NameTooLong,
            io::ErrorKind::FileTooLarge => FileError::FileTooLarge,
            io::ErrorKind::StorageFull => FileError::StorageFull,
            io::ErrorKind::ReadOnlyFilesystem => FileError::ReadOnlyFileSystem,
            io::ErrorKind::ResourceBusy => FileError::Busy,
            io::ErrorKind::CrossesDevices => FileError::CrossDevice,
            io::ErrorKind::Unsupported => FileError::Unsupported,
            _ => FileError::Io(error.to_string()),
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            FileError::NotFound => "not found",
            FileError::Exists => "already exists",
            FileError::NotDirectory => "not a directory",
            FileError::IsDirectory => "is a directory",
            FileError::NotEmpty => "directory not empty",
            FileError::AccessDenied => "access denied",
            FileError::Revoked => "capability revoked",
            FileError::Invalid => "invalid argument",
            FileError::NameTooLong => "name too long",
            FileError::Loop => "symlink loop or disallowed link",
            FileError::FileTooLarge => "file too large",
            FileError::StorageFull => "storage full",
            FileError::ReadOnlyFileSystem => "read-only filesystem",
            FileError::Busy => "resource busy",
            FileError::CrossDevice => "cross-device rename",
            FileError::Unsupported => "operation not supported",
            FileError::Io(reason) => reason,
        };
        f.write_str(msg)
    }
}

impl std::error::Error for FileError {}
