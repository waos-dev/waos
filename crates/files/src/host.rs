//! Host directory & file implementation backed by `cap-std`.
//!
//! Improvements over waos3:
//! - Cross-directory `rename_to` works across any two `HostDirectory` instances.
//! - On Unix, `HostFile::read` / `write` use lock-free `pread` / `pwrite` via `rustix::io`.

use std::any::Any;
use std::io;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, FileType};
use rustix::io::Errno;

use crate::{Directory, Entry, File, FileError, Kind, Metadata, Node, OpenOptions};

#[derive(Clone)]
pub struct HostDirectory {
    dir: Arc<Dir>,
}

impl HostDirectory {
    pub fn open(path: impl AsRef<Path>) -> io::Result<HostDirectory> {
        let dir = Dir::open_ambient_dir(path, ambient_authority())?;
        Ok(HostDirectory { dir: Arc::new(dir) })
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
        let path = path.to_owned();
        let opened = self.on_host(move |dir| open_in_dir(dir, &path, options)).await?;
        Ok(match opened {
            Opened::Directory(dir) => {
                Node::Directory(Arc::new(HostDirectory { dir: Arc::new(dir) }))
            }
            Opened::File(file) => Node::File(Arc::new(HostFile::new(file))),
        })
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        self.on_host(|dir| {
            let mut entries = Vec::new();
            for entry in dir.entries()? {
                let entry = entry?;
                if let Ok(name) = entry.file_name().into_string() {
                    let kind = kind_of(entry.file_type()?);
                    entries.push(Entry { name, kind });
                }
            }
            Ok(entries)
        })
        .await
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        let path = path.to_owned();
        self.on_host(move |dir| {
            let metadata = if follow_links {
                dir.metadata(&path)?
            } else {
                dir.symlink_metadata(&path)?
            };
            Ok(metadata_of(&metadata))
        })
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
}

fn open_in_dir(dir: &Dir, path: &str, options: OpenOptions) -> io::Result<Opened> {
    if options.create && options.directory {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if options.create && options.exclusive {
        return Ok(Opened::File(dir.open_with(path, &host_options(options))?));
    }
    let found = if options.follow_links {
        dir.metadata(path)
    } else {
        dir.symlink_metadata(path)
    };
    match found {
        Ok(found) if found.is_dir() && options.write => Err(io::ErrorKind::IsADirectory.into()),
        Ok(found) if found.is_dir() && options.follow_links => {
            Ok(Opened::Directory(dir.open_dir(path)?))
        }
        Ok(found) if found.is_dir() => Ok(Opened::Directory(dir.open_dir_nofollow(path)?)),
        Ok(found) if found.file_type().is_symlink() => Err(Errno::LOOP.into()),
        Ok(_) if options.directory => Err(io::ErrorKind::NotADirectory.into()),
        Ok(_) => Ok(Opened::File(dir.open_with(path, &host_options(options))?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound && options.create => {
            Ok(Opened::File(dir.open_with(path, &host_options(options))?))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn is_loop(error: &io::Error) -> bool {
    Errno::from_io_error(error) == Some(Errno::LOOP)
}

enum Opened {
    Directory(Dir),
    File(cap_std::fs::File),
}

#[cfg(unix)]
struct HostFile {
    file: Arc<cap_std::fs::File>,
    /// Only serializes `append` (which temporarily toggles `O_APPEND`).
    append_lock: Arc<std::sync::Mutex<()>>,
}

#[cfg(unix)]
impl HostFile {
    fn new(file: cap_std::fs::File) -> Self {
        Self {
            file: Arc::new(file),
            append_lock: Arc::new(std::sync::Mutex::new(())),
        }
    }
}

#[cfg(unix)]
#[async_trait]
impl File for HostFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || {
            let mut buf = vec![0u8; length];
            let mut total = 0usize;
            while total < length {
                let n = rustix::io::pread(&*file, &mut buf[total..], offset + total as u64)
                    .map_err(io::Error::from)?;
                if n == 0 {
                    break;
                }
                total += n;
            }
            buf.truncate(total);
            Ok(buf)
        })
        .await
    }

    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || {
            let mut written = 0usize;
            while written < bytes.len() {
                let n = rustix::io::pwrite(&*file, &bytes[written..], offset + written as u64)
                    .map_err(io::Error::from)?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "short pwrite"));
                }
                written += n;
            }
            Ok(())
        })
        .await
    }

    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

        let file = self.file.clone();
        let lock = self.append_lock.clone();
        on_blocking_thread(move || {
            let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            let flags = fcntl_getfl(&*file).map_err(io::Error::from)?;
            fcntl_setfl(&*file, flags | OFlags::APPEND).map_err(io::Error::from)?;
            let mut written = 0usize;
            let res = loop {
                if written >= bytes.len() {
                    break Ok(());
                }
                match rustix::io::write(&*file, &bytes[written..]) {
                    Ok(0) => {
                        break Err(io::Error::new(io::ErrorKind::WriteZero, "short append"));
                    }
                    Ok(n) => written += n,
                    Err(e) => break Err(io::Error::from(e)),
                }
            };
            let _ = fcntl_setfl(&*file, flags);
            res
        })
        .await
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || Ok(metadata_of(&file.metadata()?))).await
    }

    async fn set_size(&self, size: u64) -> Result<(), FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || file.set_len(size)).await
    }

    async fn sync(&self) -> Result<(), FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || file.sync_all()).await
    }
}

#[cfg(windows)]
struct HostFile {
    file: Arc<std::sync::Mutex<cap_std::fs::File>>,
}

#[cfg(windows)]
impl HostFile {
    fn new(file: cap_std::fs::File) -> Self {
        Self {
            file: Arc::new(std::sync::Mutex::new(file)),
        }
    }
}

#[cfg(windows)]
#[async_trait]
impl File for HostFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        use std::io::{Read, Seek, SeekFrom};
        let file = self.file.clone();
        on_blocking_thread(move || {
            let mut guard = file.lock().unwrap_or_else(|p| p.into_inner());
            guard.seek(SeekFrom::Start(offset))?;
            let mut buf = Vec::new();
            (&mut *guard).take(length as u64).read_to_end(&mut buf)?;
            Ok(buf)
        })
        .await
    }

    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        use std::io::{Seek, SeekFrom, Write};
        let file = self.file.clone();
        on_blocking_thread(move || {
            let mut guard = file.lock().unwrap_or_else(|p| p.into_inner());
            guard.seek(SeekFrom::Start(offset))?;
            guard.write_all(&bytes)
        })
        .await
    }

    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        use std::io::Write;
        use cap_fs_ext::Reopen;
        let file = self.file.clone();
        on_blocking_thread(move || {
            let guard = file.lock().unwrap_or_else(|p| p.into_inner());
            let mut opts = cap_std::fs::OpenOptions::new();
            opts.append(true);
            guard.reopen(&opts)?.write_all(&bytes)
        })
        .await
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || {
            let guard = file.lock().unwrap_or_else(|p| p.into_inner());
            Ok(metadata_of(&guard.metadata()?))
        })
        .await
    }

    async fn set_size(&self, size: u64) -> Result<(), FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || {
            let guard = file.lock().unwrap_or_else(|p| p.into_inner());
            guard.set_len(size)
        })
        .await
    }

    async fn sync(&self) -> Result<(), FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || {
            let guard = file.lock().unwrap_or_else(|p| p.into_inner());
            guard.sync_all()
        })
        .await
    }
}

async fn on_blocking_thread<R: Send + 'static>(
    call: impl FnOnce() -> io::Result<R> + Send + 'static,
) -> Result<R, FileError> {
    match tokio::task::spawn_blocking(call).await {
        Ok(result) => Ok(result?),
        Err(error) => Err(FileError::Io(error.to_string())),
    }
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

fn metadata_of(metadata: &cap_std::fs::Metadata) -> Metadata {
    Metadata {
        kind: kind_of(metadata.file_type()),
        size: metadata.len(),
        links: metadata.nlink(),
        accessed: metadata.accessed().ok().map(|t| t.into_std()),
        modified: metadata.modified().ok().map(|t| t.into_std()),
        identity: (metadata.dev(), metadata.ino()),
    }
}
