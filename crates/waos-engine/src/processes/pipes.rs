//! A child's output pipes: what it writes to its standard output and errors, each read by its
//! parent as a stream (`process.stdout`, `process.stderr`). Its input is a stream its parent hands
//! it (`command.set-stdin`), read through [`StandardInput`](crate::wasi::StandardInput).
//!
//! The invariants: a write waits until its reader has room, so a reader that stops reading stops
//! the writer, as a pipe does; what is written after the reader dropped its end is thrown away,
//! not waited on; and each pipe ends once its writer is gone, the child's end with it.

use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::channel::mpsc;
use waos_capabilities::{OutputStream, ProgramOutput};

use crate::sync::locked;

/// How many writes wait in a pipe beyond the one each writer may always send: none, so a writer
/// waits for its reader.
const WAITING_WRITES: usize = 0;

/// A child's output pipes: where its output and errors go, for the child, and their reading ends,
/// for its parent.
pub(crate) struct OutputPipes {
    pub(crate) written: Arc<dyn ProgramOutput>,
    pub(crate) stdout: mpsc::Receiver<Vec<u8>>,
    pub(crate) stderr: mpsc::Receiver<Vec<u8>>,
}

impl OutputPipes {
    pub(crate) fn new() -> OutputPipes {
        let (output, stdout) = mpsc::channel(WAITING_WRITES);
        let (errors, stderr) = mpsc::channel(WAITING_WRITES);
        let written = Arc::new(PipedOutput {
            output: Mutex::new(output),
            errors: Mutex::new(errors),
        });
        OutputPipes {
            written,
            stdout,
            stderr,
        }
    }
}

/// The writing ends of a child's output and errors, which its standard streams write to.
struct PipedOutput {
    output: Mutex<mpsc::Sender<Vec<u8>>>,
    errors: Mutex<mpsc::Sender<Vec<u8>>>,
}

impl ProgramOutput for PipedOutput {
    fn poll_write(&self, stream: OutputStream, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<usize> {
        let pipe = match stream {
            OutputStream::Stdout => &self.output,
            OutputStream::Stderr => &self.errors,
        };
        let mut pipe = locked(pipe);
        match pipe.poll_ready(cx) {
            Poll::Pending => Poll::Pending,
            // Its reader dropped its end: what follows is thrown away.
            Poll::Ready(Err(_)) => Poll::Ready(bytes.len()),
            Poll::Ready(Ok(())) => {
                // Taken whole: room was made for it.
                let _ = pipe.start_send(bytes.to_vec());
                Poll::Ready(bytes.len())
            }
        }
    }
}
