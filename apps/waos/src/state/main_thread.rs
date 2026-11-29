//! A value that lives on the main thread, reached from any thread ([`MainThread`]), as Chromium's
//! `base::SequenceBound<T>` and objc2's `MainThreadBound` are: the engine calls the shell's and
//! the device's parts from programs' threads, while Waft's `App`, as AppKit, Win32 and Flutter's
//! UI thread, is the main thread's alone. Each part keeps its Waft objects in one such value, and
//! a call posted through any handle of it runs there, with the value and the `App`.
//!
//! A call is a closure posted on a channel that a task of the `App` serves (`App::spawn`), so the
//! main thread wakes for it as for any task; Waft has no door for work from another thread
//! besides a task's waker.
//!
//! The invariant: the calls posted through a value's handles run on the main thread, one at a
//! time, in the order posted; and a call that can no longer run, as WaOS quits and the `App`
//! goes with its tasks, answers [`MainThreadEnded`] at once, and one whose answer can no longer
//! come answers it as that is known, so a caller is never left waiting.

use std::future::Future;

use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures::channel::oneshot;
use futures::{FutureExt, StreamExt};
use waft::App;

/// One call of the value, with the `App`.
type Call<T> = Box<dyn FnOnce(&mut T, &mut App) + Send>;

/// A handle any thread can hold to a value that lives on the main thread. Clones reach the same
/// value.
pub(crate) struct MainThread<T> {
    calls: UnboundedSender<Call<T>>,
}

/// The value's calls, still to be run on the main thread by [`serve`](Self::serve): for a part
/// whose handle is handed out before the main thread makes its value.
pub(crate) struct MainThreadCalls<T> {
    arriving: UnboundedReceiver<Call<T>>,
}

/// The main thread runs no more calls: WaOS is quitting.
#[derive(Debug)]
pub(crate) struct MainThreadEnded;

impl<T: 'static> MainThread<T> {
    /// A handle whose value the main thread makes later, and the calls it posts until then.
    pub(crate) fn later() -> (MainThread<T>, MainThreadCalls<T>) {
        let (calls, arriving) = mpsc::unbounded();
        (MainThread { calls }, MainThreadCalls { arriving })
    }

    /// Calls the value on the main thread, in the order posted, answering nothing.
    pub(crate) fn post(
        &self,
        call: impl FnOnce(&mut T, &mut App) + Send + 'static,
    ) -> Result<(), MainThreadEnded> {
        self.send(Box::new(call))
    }

    /// Calls the value on the main thread, in the order posted, and answers what the work the
    /// call starts there comes to, once it has: a dialog the user answers, a camera that opens.
    pub(crate) fn call_then<R: Send + 'static, F: Future<Output = R> + 'static>(
        &self,
        call: impl FnOnce(&mut T, &mut App) -> F + Send + 'static,
    ) -> impl Future<Output = Result<R, MainThreadEnded>> + Send + 'static {
        let (answer, answered) = oneshot::channel();
        let _ = self.send(Box::new(|value, app| {
            let answering = call(value, app);
            // Dropping the task's handle detaches it.
            drop(app.spawn(async move |_| {
                // A caller that went meanwhile hears nothing.
                let _ = answer.send(answering.await);
            }));
        }));
        answered.map(|answer| answer.map_err(|_| MainThreadEnded))
    }

    fn send(&self, call: Call<T>) -> Result<(), MainThreadEnded> {
        self.calls.unbounded_send(call).map_err(|_| {
            tracing::info!("WaOS is quitting: a call to the main thread goes nowhere");
            MainThreadEnded
        })
    }
}

impl<T> Clone for MainThread<T> {
    fn clone(&self) -> Self {
        MainThread {
            calls: self.calls.clone(),
        }
    }
}

impl<T: 'static> MainThreadCalls<T> {
    /// From now on, runs each call posted on `value`, on the main thread, until every handle is
    /// gone; `value` is dropped there then.
    pub(crate) fn serve(self, app: &App, value: T) {
        let mut arriving = self.arriving;
        // Dropping the task's handle detaches it.
        drop(app.spawn(async move |cx| {
            let mut value = value;
            while let Some(call) = arriving.next().await {
                cx.update(|app| call(&mut value, app));
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_posted_once_nothing_serves_the_value_answers_that_the_main_thread_ended() {
        let (value, calls) = MainThread::<u32>::later();
        drop(calls);
        assert!(value.post(|_, _| {}).is_err());
        let answer = futures::executor::block_on(value.call_then(|_, _| async { 1 }));
        assert!(answer.is_err());
    }
}
