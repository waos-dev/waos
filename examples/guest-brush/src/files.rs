//! File redirections (`>`, `>>`, `<`) for `brush`, backed by WASI 0.3 filesystem descriptors
//! and `waos:fs/handles` (`export-file-reader` / `export-file-writer`).

use std::any::Any;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use brush_core::openfiles::{OpenOptions, Stream};

use wasdk::filesystem::{Descriptor, DescriptorFlags, OpenFlags, PathFlags};
use wasdk::os::fs::handles as fs_handles;
use wasdk::os::kernel::handles::Handle;
use wasdk::preopens;

/// An opened file used for shell redirections, usable both directly by shell builtins
/// (`Read` / `Write`) and exported as a `ByteReader` / `ByteWriter` handle for child processes.
pub struct RedirectedFile {
    descriptor: Arc<Descriptor>,
    offset: Arc<AtomicU64>,
    append: bool,
}

impl RedirectedFile {
    pub fn open(path: &Path, options: OpenOptions) -> io::Result<Self> {
        let root = preopens::get_directories()
            .into_iter()
            .find(|(_, p)| p == "/")
            .map(|(d, _)| d)
            .ok_or_else(|| io::Error::other("virtual `/` root not preopened"))?;

        let rel = path.to_string_lossy();
        let rel = rel.trim_start_matches('/');
        if rel.is_empty() {
            return Err(io::Error::new(io::ErrorKind::IsADirectory, "cannot open `/` as file"));
        }

        let mut open_flags = OpenFlags::empty();
        if options.create {
            open_flags |= OpenFlags::CREATE;
        }
        if options.create_new {
            open_flags |= OpenFlags::CREATE | OpenFlags::EXCLUSIVE;
        }
        if options.truncate {
            open_flags |= OpenFlags::TRUNCATE;
        }

        let mut desc_flags = DescriptorFlags::empty();
        if options.read {
            desc_flags |= DescriptorFlags::READ;
        }
        if options.write || options.append {
            desc_flags |= DescriptorFlags::WRITE;
        }

        let descriptor = wasdk::block_on(root.open_at(
            PathFlags::SYMLINK_FOLLOW,
            rel.to_owned(),
            open_flags,
            desc_flags,
        ))
        .map_err(|e| io::Error::other(format!("open `{rel}` failed: {e:?}")))?;

        Ok(Self {
            descriptor: Arc::new(descriptor),
            offset: Arc::new(AtomicU64::new(0)),
            append: options.append,
        })
    }

    pub fn to_reader_handle(&self) -> io::Result<Handle> {
        fs_handles::export_file_reader(&self.descriptor).map_err(io::Error::other)
    }

    pub fn to_writer_handle(&self) -> io::Result<Handle> {
        fs_handles::export_file_writer(&self.descriptor, self.append).map_err(io::Error::other)
    }
}

impl Read for RedirectedFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let pos = self.offset.load(Ordering::Relaxed);
        let bytes = wasdk::block_on(async {
            let (mut stream, done) = self.descriptor.read_via_stream(pos);
            let mut out = Vec::with_capacity(buf.len().min(64 * 1024));
            while out.len() < buf.len() {
                match stream.next().await {
                    Some(b) => out.push(b),
                    None => break,
                }
            }
            drop(stream);
            let _ = done.await;
            out
        });
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        self.offset.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl Write for RedirectedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let data = buf.to_vec();
        let len = data.len() as u64;
        let res = wasdk::block_on(async {
            let (mut writer, reader) = wasdk::wit_stream::new::<u8>();
            let done = if self.append {
                self.descriptor.append_via_stream(reader)
            } else {
                let pos = self.offset.fetch_add(len, Ordering::Relaxed);
                self.descriptor.write_via_stream(reader, pos)
            };
            writer.write_all(data).await;
            drop(writer);
            done.await
        });
        res.map_err(|e| io::Error::other(format!("write failed: {e:?}")))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stream for RedirectedFile {
    fn clone_box(&self) -> Box<dyn Stream> {
        Box::new(RedirectedFile {
            descriptor: self.descriptor.clone(),
            offset: self.offset.clone(),
            append: self.append,
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
