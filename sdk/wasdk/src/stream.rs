//! Reusable-buffer `futures::Stream` adapter over Component Model [`StreamReader`]s.
//!
//! Reading one item at a time via `StreamReader::next()` allocates a fresh 1-element `Vec` and
//! crosses the Wasm/host boundary on every event. [`into_stream`] amortizes those crossings by
//! reading up to `batch_capacity` ready items per call while reusing a single `Vec<T>` across
//! reads and yielding items strictly in FIFO order, keeping transport batch boundaries invisible
//! to consumers.

use futures::Stream;
use futures::stream;

use crate::{StreamReader, StreamResult};

/// Default per-read capacity for high-frequency streams such as `View::events()`.
pub const DEFAULT_BATCH_CAPACITY: usize = 64;

/// Adapts `reader` into a [`futures::Stream`] using [`DEFAULT_BATCH_CAPACITY`].
pub fn into_stream<T: 'static>(reader: StreamReader<T>) -> impl Stream<Item = T> {
    into_stream_with_capacity(reader, DEFAULT_BATCH_CAPACITY)
}

/// Adapts `reader` into a [`futures::Stream`] reading up to `batch_capacity` items per host call
/// while reusing the same `Vec<T>` allocation across reads.
pub fn into_stream_with_capacity<T: 'static>(
    reader: StreamReader<T>,
    batch_capacity: usize,
) -> impl Stream<Item = T> {
    let buf = Vec::with_capacity(batch_capacity.max(1));
    stream::unfold(
        (reader, buf, false),
        |(mut reader, mut buf, mut eof)| async move {
            loop {
                if let Some(item) = buf.pop() {
                    return Some((item, (reader, buf, eof)));
                }
                if eof {
                    return None;
                }
                let (result, mut filled) = reader.read(buf).await;
                eof = matches!(result, StreamResult::Dropped);
                if filled.len() > 1 {
                    filled.reverse();
                }
                buf = filled;
            }
        },
    )
}
