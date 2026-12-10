//! Host file implementation backed by `cap-std`.
//!
//! On Unix, positional reads and writes use lock-free `pread` / `pwrite` via `rustix::io`.
//! On Windows, operations serialize around `Mutex<File>` + `seek`.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;

use crate::host::{metadata_of, on_blocking_thread};
use crate::{FileBackend, FileError, Metadata};

#[cfg(unix)]
pub(crate) struct HostFile {
    file: Arc<cap_std::fs::File>,
    /// Only serializes `append` (which temporarily toggles `O_APPEND`).
    append_lock: Arc<std::sync::Mutex<()>>,
}

#[cfg(unix)]
impl HostFile {
    pub(crate) fn new(file: cap_std::fs::File) -> Self {
        Self {
            file: Arc::new(file),
            append_lock: Arc::new(std::sync::Mutex::new(())),
        }
    }
}

#[cfg(unix)]
#[async_trait]
impl FileBackend for HostFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || pread_up_to(&file, offset, length)).await
    }

    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || pwrite_all(&file, offset, &bytes)).await
    }

    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        let file = self.file.clone();
        let lock = self.append_lock.clone();
        on_blocking_thread(move || {
            let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            append_with_o_append(&file, &bytes)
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

#[cfg(unix)]
fn pread_up_to(file: &cap_std::fs::File, offset: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; length];
    let mut total = 0usize;
    while total < length {
        let n = rustix::io::pread(file, &mut buf[total..], offset + total as u64)
            .map_err(io::Error::from)?;
        if n == 0 {
            break;
        }
        total += n;
    }
    buf.truncate(total);
    Ok(buf)
}

#[cfg(unix)]
fn pwrite_all(file: &cap_std::fs::File, offset: u64, bytes: &[u8]) -> io::Result<()> {
    let mut written = 0usize;
    while written < bytes.len() {
        let n = rustix::io::pwrite(file, &bytes[written..], offset + written as u64)
            .map_err(io::Error::from)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short pwrite"));
        }
        written += n;
    }
    Ok(())
}

#[cfg(unix)]
fn append_with_o_append(file: &cap_std::fs::File, bytes: &[u8]) -> io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

    let original_flags = fcntl_getfl(file).map_err(io::Error::from)?;
    fcntl_setfl(file, original_flags | OFlags::APPEND).map_err(io::Error::from)?;
    let write_result = write_all_fd(file, bytes);
    let _ = fcntl_setfl(file, original_flags);
    write_result
}

#[cfg(unix)]
fn write_all_fd(file: &cap_std::fs::File, bytes: &[u8]) -> io::Result<()> {
    let mut written = 0usize;
    while written < bytes.len() {
        let n = rustix::io::write(file, &bytes[written..]).map_err(io::Error::from)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short append"));
        }
        written += n;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) struct HostFile {
    file: Arc<std::sync::Mutex<cap_std::fs::File>>,
}

#[cfg(windows)]
impl HostFile {
    pub(crate) fn new(file: cap_std::fs::File) -> Self {
        Self {
            file: Arc::new(std::sync::Mutex::new(file)),
        }
    }

    async fn on_file<R: Send + 'static>(
        &self,
        call: impl FnOnce(&mut cap_std::fs::File) -> io::Result<R> + Send + 'static,
    ) -> Result<R, FileError> {
        let file = self.file.clone();
        on_blocking_thread(move || {
            let mut guard = file.lock().unwrap_or_else(|p| p.into_inner());
            call(&mut guard)
        })
        .await
    }
}

#[cfg(windows)]
#[async_trait]
impl FileBackend for HostFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        use std::io::{Read, Seek, SeekFrom};
        self.on_file(move |file| {
            file.seek(SeekFrom::Start(offset))?;
            let mut buf = Vec::new();
            file.take(length as u64).read_to_end(&mut buf)?;
            Ok(buf)
        })
        .await
    }

    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        use std::io::{Seek, SeekFrom, Write};
        self.on_file(move |file| {
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(&bytes)
        })
        .await
    }

    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        use cap_fs_ext::Reopen;
        use std::io::Write;
        self.on_file(move |file| {
            let mut opts = cap_std::fs::OpenOptions::new();
            opts.append(true);
            file.reopen(&opts)?.write_all(&bytes)
        })
        .await
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        self.on_file(|file| Ok(metadata_of(&file.metadata()?)))
            .await
    }

    async fn set_size(&self, size: u64) -> Result<(), FileError> {
        self.on_file(move |file| file.set_len(size)).await
    }

    async fn sync(&self) -> Result<(), FileError> {
        self.on_file(|file| file.sync_all()).await
    }
}
