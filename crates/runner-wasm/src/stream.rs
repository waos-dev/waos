//! Adapter projecting any `futures::Stream` onto a Wasmtime Component Model `StreamReader`.

use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use futures::Stream;
use wasmtime::component::{
    Destination, Lift, Lower, StreamProducer, StreamReader, StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, StoreContextMut};

use crate::WasmProcess;

/// Upper bound on items drained in one `poll_produce` call so a noisy producer cannot monopolize
/// a single host poll even when the guest supplies a large read buffer.
const MAX_BATCH_ITEMS: usize = 256;

/// Wraps an optional `futures::Stream` into a Component Model `StreamReader`, mapping each item
/// lazily with `map` (with access to `StoreContextMut<WasmProcess>` for handle insertion).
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

enum DrainOutcome<Item> {
    Ready { items: Vec<Item>, ended: bool },
    Ended,
    Pending,
}

/// Pulls the first available item with `cx`, then non-blockingly drains up to `limit` already-ready
/// items using a noop waker so we never register spurious wakeups when returning `Ready`.
fn poll_drain_batch<S, Item, E>(
    stream: &mut Option<S>,
    cx: &mut Context<'_>,
    limit: usize,
    mut map: impl FnMut(S::Item) -> Result<Item, E>,
) -> Result<DrainOutcome<Item>, E>
where
    S: Stream + Unpin,
{
    let Some(inner) = stream.as_mut() else {
        return Ok(DrainOutcome::Ended);
    };
    let first = match Pin::new(&mut *inner).poll_next(cx) {
        Poll::Ready(Some(item)) => map(item)?,
        Poll::Ready(None) => {
            *stream = None;
            return Ok(DrainOutcome::Ended);
        }
        Poll::Pending => return Ok(DrainOutcome::Pending),
    };

    let mut items = Vec::with_capacity(limit.min(8));
    items.push(first);

    let mut noop_cx = Context::from_waker(Waker::noop());
    let mut ended = false;
    while items.len() < limit {
        match Pin::new(&mut *inner).poll_next(&mut noop_cx) {
            Poll::Ready(Some(item)) => items.push(map(item)?),
            Poll::Ready(None) => {
                *stream = None;
                ended = true;
                break;
            }
            Poll::Pending => break,
        }
    }

    Ok(DrainOutcome::Ready { items, ended })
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
    type Buffer = VecBuffer<Item>;

    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, WasmProcess>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let this = self.get_mut();
        if this.stream.is_none() {
            return Poll::Ready(Ok(StreamResult::Dropped));
        }

        let remaining = match destination.remaining(store.as_context_mut()) {
            Ok(remaining) => remaining,
            Err(err) => return Poll::Ready(Err(err)),
        };
        // Zero-length readiness probe: complete immediately without pulling an item out of
        // `this.stream`, so items never sit unrevoked in an intermediate buffer.
        if remaining == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let limit = remaining.unwrap_or(1).min(MAX_BATCH_ITEMS);

        match poll_drain_batch(&mut this.stream, cx, limit, |item| {
            (this.map)(store.as_context_mut(), item)
        }) {
            Ok(DrainOutcome::Ready { items, ended }) => {
                destination.set_buffer(VecBuffer::from(items));
                let result = if ended {
                    StreamResult::Dropped
                } else {
                    StreamResult::Completed
                };
                Poll::Ready(Ok(result))
            }
            Ok(DrainOutcome::Ended) => Poll::Ready(Ok(StreamResult::Dropped)),
            Ok(DrainOutcome::Pending) if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Ok(DrainOutcome::Pending) => Poll::Pending,
            Err(err) => Poll::Ready(Err(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct ScriptedStream {
        steps: VecDeque<Poll<Option<u32>>>,
    }

    impl Stream for ScriptedStream {
        type Item = u32;

        fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<u32>> {
            self.get_mut().steps.pop_front().unwrap_or(Poll::Pending)
        }
    }

    #[test]
    fn drains_ready_items_up_to_limit_without_blocking() {
        let mut stream = Some(ScriptedStream {
            steps: VecDeque::from([
                Poll::Ready(Some(1)),
                Poll::Ready(Some(2)),
                Poll::Ready(Some(3)),
                Poll::Pending,
            ]),
        });
        let mut cx = Context::from_waker(Waker::noop());

        let outcome = poll_drain_batch(&mut stream, &mut cx, 2, |n| Ok::<_, ()>(n * 10)).unwrap();
        match outcome {
            DrainOutcome::Ready { items, ended } => {
                assert_eq!(items, vec![10, 20]);
                assert!(!ended);
            }
            _ => panic!("expected Ready"),
        }

        let outcome = poll_drain_batch(&mut stream, &mut cx, 8, |n| Ok::<_, ()>(n * 10)).unwrap();
        match outcome {
            DrainOutcome::Ready { items, ended } => {
                assert_eq!(items, vec![30]);
                assert!(!ended);
            }
            _ => panic!("expected Ready"),
        }
    }

    #[test]
    fn reports_eof_alongside_final_batch_and_drops_stream() {
        let mut stream = Some(ScriptedStream {
            steps: VecDeque::from([
                Poll::Ready(Some(7)),
                Poll::Ready(Some(8)),
                Poll::Ready(None),
            ]),
        });
        let mut cx = Context::from_waker(Waker::noop());

        let outcome = poll_drain_batch(&mut stream, &mut cx, 8, Ok::<_, ()>).unwrap();
        match outcome {
            DrainOutcome::Ready { items, ended } => {
                assert_eq!(items, vec![7, 8]);
                assert!(ended);
            }
            _ => panic!("expected final batch with ended=true"),
        }
        assert!(stream.is_none());
        assert!(matches!(
            poll_drain_batch(&mut stream, &mut cx, 8, Ok::<_, ()>).unwrap(),
            DrainOutcome::Ended
        ));
    }
}
