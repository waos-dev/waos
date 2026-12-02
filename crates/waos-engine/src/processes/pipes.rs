//! A process's pipes: what its starter writes to its input, and what it writes to its output and
//! errors, each read by its starter through `machines.pipes`, as a machine's command's are.
//!
//! The invariants: a write waits until its reader has room, so a reader that stops reading stops
//! the writer, as a pipe does; what is written after the reader dropped its end is thrown away,
//! not waited on; and each pipe ends once its writer is gone, the process's ends with it.

use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::{FutureExt, SinkExt, StreamExt};
use waos_capabilities::{ChildInput, ExecError, OutputStream, ProgramOutput};

use crate::machines::Pipes;
use crate::sync::locked;
use crate::wasi::StandardInput;

/// How many writes wait in a pipe beyond the one each writer may always send: none, so a writer
/// waits for its reader.
const WAITING_WRITES: usize = 0;

/// A process's three pipes: its input and where its output goes, for the process, and the other
/// ends, for its starter.
pub(crate) fn pipes() -> (StandardInput, Arc<dyn ProgramOutput>, Pipes) {
    let (to_input, input) = mpsc::channel(WAITING_WRITES);
    let (output, from_output) = mpsc::channel(WAITING_WRITES);
    let (errors, from_errors) = mpsc::channel(WAITING_WRITES);
    let written = Arc::new(PipedOutput {
        output: Mutex::new(output),
        errors: Mutex::new(errors),
    });
    let starter = Pipes::new(
        Box::new(PipeInput(Mutex::new(Some(to_input)))),
        from_output.boxed(),
        from_errors.boxed(),
    );
    (StandardInput::piped(input), written, starter)
}

/// The writing end of a process's input, which its starter holds.
struct PipeInput(Mutex<Option<mpsc::Sender<Vec<u8>>>>);

impl ChildInput for PipeInput {
    fn write(&self, data: Vec<u8>) -> BoxFuture<'static, Result<(), ExecError>> {
        let Some(mut input) = locked(&self.0).clone() else {
            return async { Err(ExecError::Failed("the input is closed".to_owned())) }.boxed();
        };
        async move {
            input
                .send(data)
                .await
                .map_err(|_| ExecError::Failed("the process has ended".to_owned()))
        }
        .boxed()
    }

    fn close(&self) {
        locked(&self.0).take();
    }
}

/// The writing ends of a process's output and errors, which its standard streams write to.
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
