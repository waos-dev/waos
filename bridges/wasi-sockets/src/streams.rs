//! WASI 0.3 stream adapters for TCP send, receive, and accept.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::oneshot;
use waos_cap_sockets::{SocketError, SocketsHandle, TcpConnection, TcpListener};
use waos_runner_wasm::WasmProcess;
use wasmtime::component::{
    Destination, Resource, Source, StreamConsumer, StreamProducer, StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, StoreContextMut};

use crate::bindings::wasi::sockets::types::{ErrorCode, IpAddressFamily};
use crate::convert::to_error_code;
use crate::{TcpSocketResource, TcpSocketState};

type Pending<T> = Pin<Box<dyn Future<Output = Result<T, SocketError>> + Send>>;

const READ_CHUNK: usize = 64 * 1024;

struct Ending(Option<oneshot::Sender<Result<(), ErrorCode>>>);

impl Ending {
    fn end(&mut self, result: Result<(), ErrorCode>) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(result);
        }
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.end(Ok(()));
    }
}

pub(crate) struct TcpReader {
    conn: Arc<dyn TcpConnection>,
    reading: Option<Pending<Vec<u8>>>,
    ending: Ending,
}

impl TcpReader {
    pub(crate) fn new(
        conn: Arc<dyn TcpConnection>,
        ending: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            conn,
            reading: None,
            ending: Ending(Some(ending)),
        }
    }
}

impl<D> StreamProducer<D> for TcpReader {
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
        let conn = me.conn.clone();
        let fut = me
            .reading
            .get_or_insert_with(|| Box::pin(async move { conn.read(READ_CHUNK).await }));
        let result = match fut.as_mut().poll(cx) {
            Poll::Pending if finish => {
                me.reading = None;
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            Poll::Pending => return Poll::Pending,
            Poll::Ready(res) => res,
        };
        me.reading = None;
        match result {
            Ok(bytes) if bytes.is_empty() => Poll::Ready(Ok(StreamResult::Dropped)),
            Ok(bytes) => {
                destination.set_buffer(VecBuffer::from(bytes));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(err) => {
                me.ending.end(Err(to_error_code(err)));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}

pub(crate) struct TcpWriter {
    conn: Arc<dyn TcpConnection>,
    writing: Option<(Pending<()>, usize)>,
    ending: Ending,
}

impl TcpWriter {
    pub(crate) fn new(
        conn: Arc<dyn TcpConnection>,
        ending: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            conn,
            writing: None,
            ending: Ending(Some(ending)),
        }
    }
}

impl Drop for TcpWriter {
    fn drop(&mut self) {
        let conn = self.conn.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = conn.shutdown_write().await;
            });
        }
    }
}

impl<D> StreamConsumer<D> for TcpWriter {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        source: Source<u8>,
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
            let chunk = bytes[..bytes.len().min(READ_CHUNK)].to_vec();
            let length = chunk.len();
            let conn = me.conn.clone();
            let write: Pending<()> = Box::pin(async move {
                let mut written = 0;
                while written < chunk.len() {
                    let n = conn.write(&chunk[written..]).await?;
                    if n == 0 {
                        return Err(SocketError::ConnectionBroken);
                    }
                    written += n;
                }
                Ok(())
            });
            me.writing = Some((write, length));
        }
        let (writing, length) = me.writing.as_mut().expect("write in flight");
        let written = std::task::ready!(writing.as_mut().poll(cx));
        let length = *length;
        me.writing = None;
        match written {
            Ok(()) => {
                source.mark_read(length);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(err) => {
                me.ending.end(Err(to_error_code(err)));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}

pub(crate) struct TcpAcceptor {
    sockets: Arc<SocketsHandle>,
    family: IpAddressFamily,
    listener: Arc<dyn TcpListener>,
    accepting: Option<Pending<Arc<dyn TcpConnection>>>,
}

impl TcpAcceptor {
    pub(crate) fn new(
        sockets: Arc<SocketsHandle>,
        family: IpAddressFamily,
        listener: Arc<dyn TcpListener>,
    ) -> Self {
        Self {
            sockets,
            family,
            listener,
            accepting: None,
        }
    }
}

impl StreamProducer<WasmProcess> for TcpAcceptor {
    type Item = Resource<TcpSocketResource>;
    type Buffer = Option<Resource<TcpSocketResource>>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, WasmProcess>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if destination.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let me = &mut *self;
        let listener = me.listener.clone();
        let fut = me
            .accepting
            .get_or_insert_with(|| Box::pin(async move { listener.accept().await }));
        let accepted = match fut.as_mut().poll(cx) {
            Poll::Pending if finish => {
                me.accepting = None;
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            Poll::Pending => return Poll::Pending,
            Poll::Ready(res) => res,
        };
        me.accepting = None;
        match accepted {
            Ok(conn) => {
                let res = TcpSocketResource::new_with_state(
                    me.sockets.clone(),
                    me.family,
                    TcpSocketState::Connected(conn),
                );
                let id = store
                    .data_mut()
                    .process_mut()
                    .handles()
                    .add(Arc::new(res))?;
                destination.set_buffer(Some(Resource::new_own(id.raw())));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(_) => Poll::Ready(Ok(StreamResult::Dropped)),
        }
    }
}
