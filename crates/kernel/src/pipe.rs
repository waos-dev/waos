//! Kernel byte-stream traits (`ByteReader`, `ByteWriter`) and in-memory bounded `pipe()`.
//!
//! Dropping all clones of `PipeWriter` signals EOF (`Ok(vec![])`) to `PipeReader`.
//! Dropping `PipeReader` causes subsequent writes on `PipeWriter` to fail with `BrokenPipe`.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{Mutex, mpsc};

/// Readable byte stream capability (e.g. `stdin`, pipe read end, socket).
#[async_trait]
pub trait ByteReader: Send + Sync + 'static {
    /// Reads up to `max_bytes`; returns an empty `Vec` on EOF.
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>>;
}

/// Writable byte stream capability (e.g. `stdout`, `stderr`, pipe write end, socket).
#[async_trait]
pub trait ByteWriter: Send + Sync + 'static {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()>;
}

/// Read end of an in-memory pipe.
pub struct PipeReader {
    state: Mutex<ReadState>,
}

struct ReadState {
    rx: mpsc::Receiver<Vec<u8>>,
    leftover: Vec<u8>,
}

/// Write end of an in-memory pipe.
pub struct PipeWriter {
    tx: mpsc::Sender<Vec<u8>>,
}

/// Creates a bounded in-memory byte pipe (capacity in queued chunks).
pub fn pipe(capacity: usize) -> (Arc<PipeWriter>, Arc<PipeReader>) {
    let (tx, rx) = mpsc::channel(capacity.max(1));
    let writer = Arc::new(PipeWriter { tx });
    let reader = Arc::new(PipeReader {
        state: Mutex::new(ReadState {
            rx,
            leftover: Vec::new(),
        }),
    });
    (writer, reader)
}

#[async_trait]
impl ByteWriter for PipeWriter {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.tx
            .send(bytes)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe reader closed"))
    }
}

#[async_trait]
impl ByteReader for PipeReader {
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>> {
        if max_bytes == 0 {
            return Ok(Vec::new());
        }
        let mut state = self.state.lock().await;
        if !state.leftover.is_empty() {
            return Ok(take_up_to(&mut state.leftover, max_bytes));
        }
        let Some(mut chunk) = state.rx.recv().await else {
            return Ok(Vec::new());
        };
        if chunk.len() <= max_bytes {
            return Ok(chunk);
        }
        state.leftover = chunk.split_off(max_bytes);
        Ok(chunk)
    }
}

fn take_up_to(buf: &mut Vec<u8>, max_bytes: usize) -> Vec<u8> {
    if buf.len() <= max_bytes {
        std::mem::take(buf)
    } else {
        let rest = buf.split_off(max_bytes);
        std::mem::replace(buf, rest)
    }
}
