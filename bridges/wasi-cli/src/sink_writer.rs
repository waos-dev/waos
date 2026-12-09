//! `StreamProducer` and `StreamConsumer` adapters bridging `ByteReader` / `ByteWriter` to WASI 0.3 streams.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::oneshot;
use waos_kernel::{ByteReader, ByteWriter};
use wasmtime::component::{
    Destination, Source, StreamConsumer, StreamProducer, StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, StoreContextMut};

use crate::ErrorCode;

const READ_CHUNK: usize = 64 * 1024;

type PendingRead = Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send>>;
type PendingWrite = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

struct StreamDone(Option<oneshot::Sender<Result<(), ErrorCode>>>);

impl StreamDone {
    fn finish(&mut self, res: Result<(), ErrorCode>) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(res);
        }
    }
}

impl Drop for StreamDone {
    fn drop(&mut self) {
        self.finish(Ok(()));
    }
}

pub(crate) struct SourceReader {
    source: Arc<dyn ByteReader>,
    reading: Option<PendingRead>,
    done: StreamDone,
}

impl SourceReader {
    pub(crate) fn new(
        source: Arc<dyn ByteReader>,
        done: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            source,
            reading: None,
            done: StreamDone(Some(done)),
        }
    }
}

impl<D> StreamProducer<D> for SourceReader {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        mut destination: Destination<'a, u8, VecBuffer<u8>>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if destination.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let me = &mut *self;
        let source = me.source.clone();
        let reading = me
            .reading
            .get_or_insert_with(|| Box::pin(async move { source.read_chunk(READ_CHUNK).await }));
        let res = match reading.as_mut().poll(cx) {
            Poll::Pending if finish => {
                me.reading = None;
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            Poll::Pending => return Poll::Pending,
            Poll::Ready(res) => res,
        };
        me.reading = None;
        match res {
            Ok(bytes) if bytes.is_empty() => Poll::Ready(Ok(StreamResult::Dropped)),
            Ok(bytes) => {
                destination.set_buffer(VecBuffer::from(bytes));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(_) => {
                me.done.finish(Err(ErrorCode::Io));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}

pub(crate) struct SinkWriter {
    sink: Arc<dyn ByteWriter>,
    writing: Option<(PendingWrite, usize)>,
    done: StreamDone,
}

impl SinkWriter {
    pub(crate) fn new(
        sink: Arc<dyn ByteWriter>,
        done: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            sink,
            writing: None,
            done: StreamDone(Some(done)),
        }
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
                me.done.finish(Err(ErrorCode::Io));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}
