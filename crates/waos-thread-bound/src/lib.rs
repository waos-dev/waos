//! A value that lives on one thread, reached from any thread by posting closures to it
//! ([`ThreadBound`]), as Chromium's `base::SequenceBound<T>` and objc2's `MainThreadBound` are:
//! the engine calls the shell's and the device's parts from programs' threads, while their objects
//! live on one thread, the main thread of a Waft app, as AppKit, Win32 and Flutter's UI thread
//! are its own, or a thread a headless WaOS keeps for them.
//!
//! The thread serves the value by polling what [`ThreadBoundCalls::serve`] answers, as one task:
//! a Waft app spawns it on the `App`, a headless WaOS runs it on its own thread. A call gets the
//! value alone; a value that needs its thread's runtime keeps a handle on it, as a Waft value keeps
//! its `AsyncApp`. A call may start work the thread finishes later ([`ThreadBound::call_then`]),
//! which the same task drives beside the calls that come after.
//!
//! The invariant: the calls posted through a value's handles run on its thread, one at a time,
//! in the order posted; and a call that can no longer run, once the task serving it is gone,
//! answers [`PostError`] at once, and one whose answer can no longer come answers it as that is
//! known, so a caller is never left waiting. The value is dropped on its thread, once every
//! handle is gone and the work its calls started is done.

use std::future::Future;

use futures::FutureExt;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures::channel::oneshot;
use futures::future::{self, Either, LocalBoxFuture};
use futures::stream::{FuturesUnordered, StreamExt};

/// One call of the value: what it does now, and the work it started, which the thread finishes.
type Call<T> = Box<dyn FnOnce(&mut T) -> Option<LocalBoxFuture<'static, ()>> + Send>;

/// A handle any thread can hold to a value that lives on one thread. Clones reach the same value.
pub struct ThreadBound<T> {
    calls: UnboundedSender<Call<T>>,
}

/// The value's calls, still to be served on its thread ([`serve`](Self::serve)): for a value
/// whose handle is handed out before its thread makes it.
pub struct ThreadBoundCalls<T> {
    arriving: UnboundedReceiver<Call<T>>,
}

/// A post or a call that found the thread serving no more calls: the task serving the value is
/// gone, as WaOS quits. As `std`'s `SendError`, it says nothing more.
#[derive(Debug)]
pub struct PostError;

impl<T: 'static> ThreadBound<T> {
    /// A handle, and the calls it posts, to serve once the value is made on its thread.
    pub fn new() -> (ThreadBound<T>, ThreadBoundCalls<T>) {
        let (calls, arriving) = mpsc::unbounded();
        (ThreadBound { calls }, ThreadBoundCalls { arriving })
    }

    /// Calls the value on its thread, in the order posted, answering nothing.
    pub fn post(&self, call: impl FnOnce(&mut T) + Send + 'static) -> Result<(), PostError> {
        self.send(Box::new(|value| {
            call(value);
            None
        }))
    }

    /// Calls the value on its thread, in the order posted; the thread finishes the work the call
    /// starts there, which answers whoever waits for it in its own way.
    pub fn post_then<F: Future<Output = ()> + 'static>(
        &self,
        call: impl FnOnce(&mut T) -> F + Send + 'static,
    ) -> Result<(), PostError> {
        self.send(Box::new(|value| Some(call(value).boxed_local())))
    }

    /// Calls the value on its thread, in the order posted, and answers what the call returns.
    pub fn call<R: Send + 'static>(
        &self,
        call: impl FnOnce(&mut T) -> R + Send + 'static,
    ) -> impl Future<Output = Result<R, PostError>> + Send + 'static {
        let (answer, answered) = oneshot::channel();
        let _ = self.send(Box::new(|value| {
            // A caller that went meanwhile hears nothing.
            let _ = answer.send(call(value));
            None
        }));
        answered.map(|answer| answer.map_err(|_| PostError))
    }

    /// Calls the value on its thread, in the order posted, and answers what the work the call
    /// starts there comes to, once the thread has finished it: a dialog the user answers, a
    /// camera that opens.
    pub fn call_then<R: Send + 'static, F: Future<Output = R> + 'static>(
        &self,
        call: impl FnOnce(&mut T) -> F + Send + 'static,
    ) -> impl Future<Output = Result<R, PostError>> + Send + 'static {
        let (answer, answered) = oneshot::channel();
        let _ = self.send(Box::new(|value| {
            let working = call(value);
            Some(
                async move {
                    // A caller that went meanwhile hears nothing.
                    let _ = answer.send(working.await);
                }
                .boxed_local(),
            )
        }));
        answered.map(|answer| answer.map_err(|_| PostError))
    }

    fn send(&self, call: Call<T>) -> Result<(), PostError> {
        self.calls.unbounded_send(call).map_err(|_| {
            tracing::info!("WaOS is quitting: a call to a value's thread goes nowhere");
            PostError
        })
    }
}

impl<T> Clone for ThreadBound<T> {
    fn clone(&self) -> Self {
        ThreadBound {
            calls: self.calls.clone(),
        }
    }
}

impl<T: 'static> ThreadBoundCalls<T> {
    /// What serves `value` on the thread that polls it: each call posted, in order, and the work
    /// the calls start, beside them; it resolves, dropping `value`, once every handle is gone and
    /// that work is done.
    pub fn serve(self, value: T) -> impl Future<Output = ()> + 'static {
        let mut arriving = self.arriving;
        async move {
            let mut value = value;
            let mut working = FuturesUnordered::new();
            loop {
                let next = if working.is_empty() {
                    Either::Left(arriving.next().await)
                } else {
                    match future::select(arriving.next(), working.next()).await {
                        Either::Left((call, _)) => Either::Left(call),
                        Either::Right(_) => Either::Right(()),
                    }
                };
                match next {
                    Either::Left(Some(call)) => {
                        if let Some(work) = call(&mut value) {
                            working.push(work);
                        }
                    }
                    Either::Left(None) => break,
                    Either::Right(()) => {}
                }
            }
            while working.next().await.is_some() {}
            drop(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::{LocalPool, block_on};
    use futures::task::LocalSpawnExt;

    use super::*;

    #[test]
    fn a_call_posted_once_nothing_serves_the_value_answers_that_its_thread_ended() {
        let (value, calls) = ThreadBound::<u32>::new();
        drop(calls);
        assert!(value.post(|_| {}).is_err());
        assert!(block_on(value.call(|_| 1)).is_err());
        assert!(block_on(value.call_then(|_| async { 1 })).is_err());
    }

    #[test]
    fn calls_run_in_the_order_posted_and_work_they_start_is_finished_beside_later_calls() {
        let (value, calls) = ThreadBound::<Vec<u32>>::new();
        let (go, gone) = oneshot::channel::<()>();
        let started = value.call_then(|seen| {
            seen.push(1);
            async move {
                let _ = gone.await;
                2
            }
        });
        value.post(|seen| seen.push(3)).unwrap();
        let seen = value.call(|seen| seen.clone());
        let mut pool = LocalPool::new();
        pool.spawner().spawn_local(calls.serve(Vec::new())).unwrap();
        assert_eq!(
            pool.run_until(seen).unwrap(),
            [1, 3],
            "a later call runs meanwhile"
        );
        let _ = go.send(());
        assert_eq!(pool.run_until(started).unwrap(), 2);
    }
}
