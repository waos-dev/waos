//! Unwind guards translating `web-audio-api` panics into Wasm traps (`trapping`) or
//! recoverable `AudioError` messages (`failing`, `failing_async`).

use std::any::Any;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};

use futures::FutureExt;

pub(crate) fn trapping<T>(call: impl FnOnce() -> T) -> wasmtime::Result<T> {
    panic::catch_unwind(AssertUnwindSafe(call))
        .map_err(|panic| wasmtime::format_err!("{}", message_of(panic.as_ref())))
}

pub(crate) fn failing<T>(call: impl FnOnce() -> T) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(call)).map_err(|panic| message_of(panic.as_ref()))
}

pub(crate) async fn failing_async<T>(call: impl Future<Output = T>) -> Result<T, String> {
    AssertUnwindSafe(call)
        .catch_unwind()
        .await
        .map_err(|panic| message_of(panic.as_ref()))
}

fn message_of(panic: &(dyn Any + Send)) -> String {
    match panic.downcast_ref::<&str>() {
        Some(message) => (*message).to_owned(),
        None => panic
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "web-audio-api failed".to_owned()),
    }
}
