//! Pipe ends for `brush`, backed by `waos:kernel/pipe`.

use std::any::Any;
use std::io::{self, Read, Write};
use std::sync::Arc;

use brush_core::extensions::Pipe;
use brush_core::openfiles::Stream;

use wasdk::os::kernel::handles::Handle;
use wasdk::os::kernel::pipe::{self, Reader, Writer};

/// Creates a `(read_end, write_end)` pair backed by a WaOS kernel pipe.
pub fn pipe() -> Pipe {
    let (writer, reader) = pipe::create_pipe();
    (
        Box::new(PipeReaderEnd {
            reader: Arc::new(reader),
        }),
        Box::new(PipeWriterEnd {
            writer: Arc::new(writer),
        }),
    )
}

pub struct PipeReaderEnd {
    reader: Arc<Reader>,
}

impl PipeReaderEnd {
    pub fn to_handle(&self) -> Handle {
        self.reader.to_handle()
    }
}

impl Read for PipeReaderEnd {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match wasdk::block_on(self.reader.read(buf.len() as u64)) {
            Ok(bytes) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            Err(msg) => Err(io::Error::other(msg)),
        }
    }
}

impl Write for PipeReaderEnd {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot write to pipe read end",
        ))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stream for PipeReaderEnd {
    fn clone_box(&self) -> Box<dyn Stream> {
        Box::new(PipeReaderEnd {
            reader: self.reader.clone(),
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct PipeWriterEnd {
    writer: Arc<Writer>,
}

impl PipeWriterEnd {
    pub fn to_handle(&self) -> Handle {
        self.writer.to_handle()
    }
}

impl Read for PipeWriterEnd {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot read from pipe write end",
        ))
    }
}

impl Write for PipeWriterEnd {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match wasdk::block_on(self.writer.write(buf.to_vec())) {
            Ok(()) => Ok(buf.len()),
            Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stream for PipeWriterEnd {
    fn clone_box(&self) -> Box<dyn Stream> {
        Box::new(PipeWriterEnd {
            writer: self.writer.clone(),
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
