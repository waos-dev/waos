//! WASI 0.3 stream and future adapters bridging `HttpBody` to Wasmtime Component Model async.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::{mpsc, oneshot};
use waos_cap_http::{HttpBody, HttpError, HttpFields};
use waos_kernel::{HandleId, RevokeToken};
use waos_runner_wasm::WasmProcess;
use wasmtime::component::{
    Destination, FutureConsumer, FutureProducer, Resource, Source, StreamConsumer, StreamProducer,
    StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, StoreContextMut};

use crate::FieldsResource;
use crate::bindings::wasi::http::types::ErrorCode;
use crate::convert::{from_wit_error_code, to_wit_error_code};

const MAX_CHUNK: usize = 64 * 1024;

type PendingSend = Pin<Box<dyn Future<Output = bool> + Send>>;
type PendingTrailers = Pin<Box<dyn Future<Output = Result<Option<HttpFields>, ErrorCode>> + Send>>;

/// Pipes a guest `stream<u8>` into an `HttpBody` chunk channel with bounded backpressure.
pub(crate) struct BodyStreamConsumer {
    tx: mpsc::Sender<Result<Vec<u8>, HttpError>>,
    sending: Option<(PendingSend, usize)>,
}

impl BodyStreamConsumer {
    pub(crate) fn new(tx: mpsc::Sender<Result<Vec<u8>, HttpError>>) -> Self {
        Self { tx, sending: None }
    }
}

impl<D> StreamConsumer<D> for BodyStreamConsumer {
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
        if me.sending.is_none() {
            let bytes = source.remaining()?;
            if bytes.is_empty() {
                return Poll::Ready(Ok(StreamResult::Completed));
            }
            if finish {
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            let chunk = bytes[..bytes.len().min(MAX_CHUNK)].to_vec();
            let len = chunk.len();
            let tx = me.tx.clone();
            let fut: PendingSend = Box::pin(async move { tx.send(Ok(chunk)).await.is_ok() });
            me.sending = Some((fut, len));
        }
        let (fut, len) = me.sending.as_mut().expect("send in flight");
        let ok = std::task::ready!(fut.as_mut().poll(cx));
        let len = *len;
        me.sending = None;
        if ok {
            source.mark_read(len);
            Poll::Ready(Ok(StreamResult::Completed))
        } else {
            Poll::Ready(Ok(StreamResult::Dropped))
        }
    }
}

/// Consumes a guest `future<result<option<trailers>, error-code>>` and delivers the extracted
/// [`HttpFields`] to the `HttpBody` trailers channel.
pub(crate) struct TrailersFutureConsumer {
    tx: Option<oneshot::Sender<Result<Option<HttpFields>, HttpError>>>,
}

impl TrailersFutureConsumer {
    pub(crate) fn new(tx: oneshot::Sender<Result<Option<HttpFields>, HttpError>>) -> Self {
        Self { tx: Some(tx) }
    }
}

impl FutureConsumer<WasmProcess> for TrailersFutureConsumer {
    type Item = Result<Option<Resource<FieldsResource>>, ErrorCode>;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        mut store: StoreContextMut<WasmProcess>,
        mut source: Source<Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<()>> {
        let mut item = None;
        source.read(store.as_context_mut(), &mut item)?;
        let result = match item {
            Some(Ok(Some(res))) => {
                let id = HandleId::from_raw(res.rep());
                let fields = store
                    .data_mut()
                    .process_mut()
                    .handles()
                    .get::<FieldsResource>(id)?
                    .clone_fields();
                let _ = store.data_mut().process_mut().handles().close(id);
                Ok(Some(fields.into_immutable()))
            }
            Some(Ok(None)) | None => Ok(None),
            Some(Err(code)) => Err(from_wit_error_code(code)),
        };
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(result);
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for TrailersFutureConsumer {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Ok(None));
        }
    }
}

/// Consumes a guest `future<result<_, error-code>>` (passed to `consume-body`) and forwards its
/// result to the request/response transmission future.
pub(crate) struct TxResultConsumer {
    tx: Option<oneshot::Sender<Result<(), ErrorCode>>>,
}

impl TxResultConsumer {
    pub(crate) fn new(tx: Option<oneshot::Sender<Result<(), ErrorCode>>>) -> Self {
        Self { tx }
    }
}

impl<D> FutureConsumer<D> for TxResultConsumer {
    type Item = Result<(), ErrorCode>;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        mut source: Source<Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<()>> {
        let mut item = None;
        source.read(store, &mut item)?;
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(item.unwrap_or(Ok(())));
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for TxResultConsumer {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Ok(()));
        }
    }
}

/// Splits an [`HttpBody`] into paired `stream<u8>` and trailers `future` producers where the
/// trailers future resolves strictly after the chunk stream closes.
pub(crate) fn split_body(body: HttpBody) -> (BodyStreamProducer, TrailersFutureProducer) {
    let parts = body.into_parts();
    let (closed_tx, closed_rx) = oneshot::channel();
    let revoke_for_stream = parts.revoke.clone();
    let stream = BodyStreamProducer {
        rx: parts.chunks,
        revoke: parts.revoke.clone(),
        revoked: Box::pin(async move { revoke_for_stream.wait_revoked().await }),
        stream_closed: Some(closed_tx),
    };
    let revoke_for_trailers = parts.revoke;
    let trailers_rx = parts.trailers;
    let trailers = TrailersFutureProducer {
        fut: Box::pin(async move {
            // WASI 0.3 invariant: trailers future resolves only after the stream is closed.
            let stream_err = closed_rx.await.ok().flatten();
            if let Some(err) = stream_err {
                return Err(err);
            }
            if revoke_for_trailers.is_revoked() {
                return Err(ErrorCode::HttpRequestDenied);
            }
            tokio::select! {
                biased;
                _ = revoke_for_trailers.wait_revoked() => Err(ErrorCode::HttpRequestDenied),
                res = trailers_rx => match res {
                    Ok(Ok(fields)) => Ok(fields),
                    Ok(Err(err)) => Err(to_wit_error_code(err)),
                    Err(_) => Ok(None),
                }
            }
        }),
    };
    (stream, trailers)
}

/// Produces a guest `stream<u8>` from an [`HttpBody`]'s chunk channel with live revocation.
pub(crate) struct BodyStreamProducer {
    rx: mpsc::Receiver<Result<Vec<u8>, HttpError>>,
    revoke: RevokeToken,
    revoked: Pin<Box<dyn Future<Output = ()> + Send>>,
    stream_closed: Option<oneshot::Sender<Option<ErrorCode>>>,
}

impl BodyStreamProducer {
    fn close_with(&mut self, err: Option<ErrorCode>) {
        if let Some(tx) = self.stream_closed.take() {
            let _ = tx.send(err);
        }
    }
}

impl Drop for BodyStreamProducer {
    fn drop(&mut self) {
        self.close_with(None);
    }
}

impl<D> StreamProducer<D> for BodyStreamProducer {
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
        if me.revoke.is_revoked() || me.revoked.as_mut().poll(cx).is_ready() {
            me.close_with(Some(ErrorCode::HttpRequestDenied));
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        loop {
            match me.rx.poll_recv(cx) {
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    me.close_with(None);
                    return Poll::Ready(Ok(StreamResult::Dropped));
                }
                Poll::Ready(Some(Ok(bytes))) if bytes.is_empty() => continue,
                Poll::Ready(Some(Ok(bytes))) => {
                    destination.set_buffer(VecBuffer::from(bytes));
                    return Poll::Ready(Ok(StreamResult::Completed));
                }
                Poll::Ready(Some(Err(err))) => {
                    me.close_with(Some(to_wit_error_code(err)));
                    return Poll::Ready(Ok(StreamResult::Dropped));
                }
            }
        }
    }
}

/// Produces a guest `future<result<option<trailers>, error-code>>` once the body stream closes.
pub(crate) struct TrailersFutureProducer {
    fut: PendingTrailers,
}

impl FutureProducer<WasmProcess> for TrailersFutureProducer {
    type Item = Result<Option<Resource<FieldsResource>>, ErrorCode>;

    fn poll_produce(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<WasmProcess>,
        finish: bool,
    ) -> Poll<wasmtime::Result<Option<Self::Item>>> {
        match self.fut.as_mut().poll(cx) {
            Poll::Pending if finish => Poll::Ready(Ok(None)),
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(Some(fields))) => {
                let id = store
                    .data_mut()
                    .process_mut()
                    .handles()
                    .add(Arc::new(FieldsResource::new(fields.into_immutable())))?;
                Poll::Ready(Ok(Some(Ok(Some(Resource::new_own(id.raw()))))))
            }
            Poll::Ready(Ok(None)) => Poll::Ready(Ok(Some(Ok(None)))),
            Poll::Ready(Err(code)) => Poll::Ready(Ok(Some(Err(code)))),
        }
    }
}
