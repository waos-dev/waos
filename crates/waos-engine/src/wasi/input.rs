//! What a program reads from its standard input: nothing, as an app started by WaOS reads, or
//! what its starter writes to a pipe, as a process piped reads. Every stream WASI opens on it
//! reads the same input, so a process given its starter's own input shares it, as a child given
//! its parent's descriptor does.
//!
//! The invariant: what is read is taken once, whichever stream reads it, and in the order it was
//! written; the input ends once its writer has closed it, or gone, and what was written is read.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::StreamExt;
use futures::channel::mpsc;
use tokio::io::{AsyncRead, ReadBuf};
use wasmtime_wasi::cli::{IsTerminal, StdinStream};

use crate::sync::locked;

/// A program's standard input. Every clone reads the same.
#[derive(Clone, Default)]
pub(crate) struct StandardInput(Option<Arc<Mutex<Piped>>>);

/// What a pipe holds for its reader: what is written, as it comes, and what is left of the last
/// write read in part.
struct Piped {
    written: mpsc::Receiver<Vec<u8>>,
    left: Vec<u8>,
}

impl StandardInput {
    /// An input with nothing in it, which ends at once.
    pub(crate) fn none() -> StandardInput {
        StandardInput(None)
    }

    /// An input read from what `written` brings, until its writer closes it.
    pub(crate) fn piped(written: mpsc::Receiver<Vec<u8>>) -> StandardInput {
        StandardInput(Some(Arc::new(Mutex::new(Piped {
            written,
            left: Vec::new(),
        }))))
    }
}

impl IsTerminal for StandardInput {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdinStream for StandardInput {
    fn async_stream(&self) -> Box<dyn AsyncRead + Send + Sync> {
        Box::new(self.clone())
    }
}

impl AsyncRead for StandardInput {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Some(piped) = &self.0 else {
            return Poll::Ready(Ok(()));
        };
        let mut piped = locked(piped);
        while piped.left.is_empty() {
            match piped.written.poll_next_unpin(cx) {
                Poll::Ready(Some(written)) => piped.left = written,
                // The writer closed it: the input ends.
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let taken = piped.left.len().min(buffer.remaining());
        buffer.put_slice(&piped.left[..taken]);
        piped.left.drain(..taken);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use futures::SinkExt;
    use tokio::io::AsyncReadExt;

    use super::*;

    #[tokio::test]
    async fn two_readers_of_one_input_take_each_byte_once_in_order() {
        let (mut writer, written) = mpsc::channel(1);
        let input = StandardInput::piped(written);
        let (mut first, mut second) = (
            Box::into_pin(input.async_stream()),
            Box::into_pin(input.async_stream()),
        );
        writer.send(b"abcd".to_vec()).await.unwrap();
        drop(writer);

        let mut two = [0; 2];
        first.read_exact(&mut two).await.unwrap();
        let mut rest = Vec::new();
        second.read_to_end(&mut rest).await.unwrap();

        assert_eq!((&two, rest.as_slice()), (b"ab", b"cd".as_slice()));
    }
}
