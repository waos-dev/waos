//! `StreamConsumer` adapter piping WASI byte streams into an `OutputSink`.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::oneshot;
use wasmtime::StoreContextMut;
use wasmtime::component::{Source, StreamConsumer, StreamResult};

use crate::{ErrorCode, OutputSink};

type PendingWrite = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

pub(crate) struct SinkWriter {
    sink: Arc<dyn OutputSink>,
    writing: Option<(PendingWrite, usize)>,
    done: Option<oneshot::Sender<Result<(), ErrorCode>>>,
}

impl SinkWriter {
    pub(crate) fn new(
        sink: Arc<dyn OutputSink>,
        done: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            sink,
            writing: None,
            done: Some(done),
        }
    }

    fn finish(&mut self, res: Result<(), ErrorCode>) {
        if let Some(tx) = self.done.take() {
            let _ = tx.send(res);
        }
    }
}

impl Drop for SinkWriter {
    fn drop(&mut self) {
        self.finish(Ok(()));
    }
}

impl<D> StreamConsumer<D> for SinkWriter {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        source: Source<'_, u8>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut source = source.as_direct(store);
        let me = &mut *self;
        if me.writing.is_none() {
            let bytes = source.remaining()?;
            if bytes.is_empty() {
                return Poll::Ready(Ok(StreamResult::Completed));
            }
            if finish {
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            let chunk = bytes.to_vec();
            let len = chunk.len();
            let sink = me.sink.clone();
            me.writing = Some((Box::pin(async move { sink.write_chunk(chunk).await }), len));
        }

        let (fut, len) = me.writing.as_mut().expect("write in flight");
        let res = std::task::ready!(fut.as_mut().poll(cx));
        let len = *len;
        me.writing = None;

        match res {
            Ok(()) => {
                source.mark_read(len);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(_) => {
                me.finish(Err(ErrorCode::Io));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}
