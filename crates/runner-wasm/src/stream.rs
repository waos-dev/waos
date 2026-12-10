//! Adapter projecting any `futures::Stream` onto a Wasmtime Component Model `StreamReader`.

use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::Stream;
use wasmtime::component::{Destination, Lift, Lower, StreamProducer, StreamReader, StreamResult};
use wasmtime::{AsContextMut, StoreContextMut};

use crate::WasmProcess;

/// Wraps an optional `futures::Stream` into a Component Model `StreamReader`, mapping each item
/// with `map` (with access to `StoreContextMut<WasmProcess>` for handle insertion when needed).
///
/// Passing `None` produces an immediately closed stream (`StreamResult::Dropped`).
pub fn stream_reader<S, Item, F>(
    store: impl AsContextMut<Data = WasmProcess>,
    stream: Option<S>,
    map: F,
) -> wasmtime::Result<StreamReader<Item>>
where
    S: Stream + Unpin + Send + 'static,
    Item: Lift + Lower + Send + Sync + 'static,
    F: FnMut(StoreContextMut<'_, WasmProcess>, S::Item) -> wasmtime::Result<Item>
        + Send
        + Unpin
        + 'static,
{
    StreamReader::new(
        store,
        MappedStreamProducer {
            stream,
            map,
            _item: PhantomData,
        },
    )
}

struct MappedStreamProducer<S, Item, F> {
    stream: Option<S>,
    map: F,
    _item: PhantomData<fn() -> Item>,
}

impl<S, Item, F> StreamProducer<WasmProcess> for MappedStreamProducer<S, Item, F>
where
    S: Stream + Unpin + Send + 'static,
    Item: Lift + Lower + Send + Sync + 'static,
    F: FnMut(StoreContextMut<'_, WasmProcess>, S::Item) -> wasmtime::Result<Item>
        + Send
        + Unpin
        + 'static,
{
    type Item = Item;
    type Buffer = Option<Item>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<'a, WasmProcess>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        let Some(stream) = this.stream.as_mut() else {
            return Poll::Ready(Ok(StreamResult::Dropped));
        };
        match Pin::new(stream).poll_next(cx) {
            Poll::Ready(Some(item)) => match (this.map)(store, item) {
                Ok(wit) => {
                    destination.set_buffer(Some(wit));
                    Poll::Ready(Ok(StreamResult::Completed))
                }
                Err(err) => Poll::Ready(Err(err)),
            },
            Poll::Ready(None) => {
                this.stream = None;
                Poll::Ready(Ok(StreamResult::Dropped))
            }
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}
