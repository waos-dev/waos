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
mod null_file;
mod single_file;
mod watch;

use std::any::Any;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;

pub use cap::{DirHandle, DirRights, FileHandle, FileRights, FsHandle};
pub use host::{HostDirectory, resolve_host_path};
pub use mounts::{
    ExternalTarget, MountRecord, MountStore, MountTable, MountedEntry, PersistRef, SERVICE_MOUNTS,
    ScopedDirectory, StoredMount,
};
pub use null_file::NullFile;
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

    /// Reads the target of a symbolic link at `path`.
    ///
    /// Follows POSIX `readlink` semantics: returns `FileError::NotFound` if `path` does not exist,
    /// `FileError::Invalid` if `path` exists and is not a symbolic link, and
    /// `FileError::Unsupported` only for backends that store symbolic links without supporting
    /// reading their target.
    async fn read_link(&self, path: &str) -> Result<String, FileError> {
        let meta = self.stat(path, false).await?;
        if meta.kind == Kind::Link {
            Err(FileError::Unsupported)
        } else {
            Err(FileError::Invalid)
        }
    }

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

#[cfg(test)]
mod resolve_tests {
    use waos_kernel::{Kernel, ProcessEnv, RevokeGate};

    use super::*;

    #[tokio::test]
    async fn resolve_host_path_confines_mounts_and_enforces_revocation() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        let main_rs = proj.join("src/main.rs");
        std::fs::write(&main_rs, b"fn main() {}").unwrap();
        let single_file = tmp.path().join("picked.txt");
        std::fs::write(&single_file, b"hi").unwrap();

        let dir_gate = RevokeGate::new();
        let dir_handle = DirHandle::new(
            Arc::new(HostDirectory::open(&proj).unwrap()),
            DirRights::READ_ONLY,
            dir_gate.token(),
        );
        let file_gate = RevokeGate::new();
        let file_handle = DirHandle::new(
            Arc::new(SingleFileDir::open_host_file(&single_file, None).unwrap()),
            DirRights::READ_ONLY,
            file_gate.token(),
        );

        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let env = ProcessEnv::new()
            .bind("/mounts/p1/proj", Arc::new(FsHandle::Dir(dir_handle)))
            .bind("/mounts/f1", Arc::new(FsHandle::Dir(file_handle)));
        let proc = kernel
            .root_job()
            .create_process("opener-test", env)
            .unwrap();

        let resolved = resolve_host_path(proc.namespace(), "/mounts/p1/proj/src/main.rs").unwrap();
        assert_eq!(resolved, Some(std::fs::canonicalize(&main_rs).unwrap()));

        let resolved_single = resolve_host_path(proc.namespace(), "/mounts/f1/picked.txt").unwrap();
        assert_eq!(
            resolved_single,
            Some(std::fs::canonicalize(&single_file).unwrap())
        );

        // Paths outside mounted roots are rejected.
        assert_eq!(
            resolve_host_path(proc.namespace(), "/etc/passwd"),
            Err(FileError::NotFound)
        );
        assert_eq!(
            resolve_host_path(proc.namespace(), "/mounts/p1/proj/../../etc/passwd"),
            Err(FileError::NotFound)
        );
        assert_eq!(
            resolve_host_path(proc.namespace(), "relative/path"),
            Err(FileError::Invalid)
        );

        // Revoked mount immediately blocks resolution.
        dir_gate.revoke();
        assert_eq!(
            resolve_host_path(proc.namespace(), "/mounts/p1/proj/src/main.rs"),
            Err(FileError::Revoked)
        );

        let _ = proc.kill();
    }
}
