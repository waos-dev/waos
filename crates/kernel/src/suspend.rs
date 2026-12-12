//! Hierarchical reversible execution suspension for jobs and capabilities.
//!
//! Mirror image of [`RevokeGate`](crate::RevokeGate) / [`RevokeToken`](crate::RevokeToken):
//! - `RevokeGate` is permanent capability revocation.
//! - `SuspendGate` is reversible execution/submission suspension (analogous to Linux
//!   `cgroup.freeze` and Zircon `zx_task_suspend`).
//!
//! Zero policy, zero clocks, zero capability coupling: a parent gate suspending cascades to all
//! child gates/tokens beneath it, and resuming restores them unless a child gate is itself
//! suspended.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};

use tokio::sync::watch;

struct SuspendState {
    /// Read lock is held during `while_active`; write lock is held while toggling `suspended` so
    /// pausing atomically waits for any currently executing critical section (e.g. `queue_submit`)
    /// to finish before `suspend()` returns.
    suspended: RwLock<bool>,
    parent: Option<Arc<SuspendState>>,
    tx: watch::Sender<bool>,
}

impl SuspendState {
    fn new(parent: Option<Arc<SuspendState>>) -> Arc<Self> {
        let (tx, _rx) = watch::channel(false);
        Arc::new(Self {
            suspended: RwLock::new(false),
            parent,
            tx,
        })
    }

    fn is_self_suspended(&self) -> bool {
        *self.suspended.read().unwrap_or_else(|p| p.into_inner())
    }

    fn is_suspended(&self) -> bool {
        if self.is_self_suspended() {
            return true;
        }
        self.parent.as_ref().is_some_and(|p| p.is_suspended())
    }

    fn set_suspended(&self, suspended: bool) {
        let mut guard = self.suspended.write().unwrap_or_else(|p| p.into_inner());
        if *guard == suspended {
            return;
        }
        *guard = suspended;
        self.tx.send_replace(suspended);
    }

    fn while_active<F: FnOnce()>(&self, f: F) -> bool {
        let guard = self.suspended.read().unwrap_or_else(|p| p.into_inner());
        if *guard {
            return false;
        }
        if let Some(parent) = &self.parent {
            parent.while_active(f)
        } else {
            f();
            true
        }
    }

    fn chain_receivers(self: &Arc<Self>) -> Vec<watch::Receiver<bool>> {
        let mut rxs = Vec::new();
        let mut cursor = Some(Arc::clone(self));
        while let Some(node) = cursor {
            rxs.push(node.tx.subscribe());
            cursor = node.parent.clone();
        }
        rxs
    }
}

/// Controller handle that can reversibly suspend and resume a job tree or capability gate.
#[derive(Clone)]
pub struct SuspendGate {
    state: Arc<SuspendState>,
}

impl SuspendGate {
    pub fn new() -> Self {
        Self {
            state: SuspendState::new(None),
        }
    }

    /// Creates a child gate that is suspended whenever either this gate or the child itself is
    /// suspended.
    pub fn child(&self) -> Self {
        Self {
            state: SuspendState::new(Some(self.state.clone())),
        }
    }

    /// Produces a read-only token carried by runners and capabilities.
    pub fn token(&self) -> SuspendToken {
        SuspendToken {
            state: self.state.clone(),
        }
    }

    /// Suspends or resumes this gate. When suspending, blocks until any active [`while_active`]
    /// critical section completes before returning.
    pub fn set_suspended(&self, suspended: bool) {
        self.state.set_suspended(suspended);
    }

    pub fn suspend(&self) {
        self.set_suspended(true);
    }

    pub fn resume(&self) {
        self.set_suspended(false);
    }

    pub fn is_suspended(&self) -> bool {
        self.state.is_suspended()
    }
}

impl Default for SuspendGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Read-only suspension token checked by runners (CPU freeze) and capabilities (e.g. GPU submit).
#[derive(Clone)]
pub struct SuspendToken {
    state: Arc<SuspendState>,
}

impl SuspendToken {
    /// A token that is never suspended.
    pub fn never() -> Self {
        Self {
            state: SuspendState::new(None),
        }
    }

    #[inline]
    pub fn is_suspended(&self) -> bool {
        self.state.is_suspended()
    }

    /// Runs `f` while holding non-suspended read locks along the gate chain; returns `false`
    /// without running `f` if this token or any ancestor is currently suspended.
    pub fn while_active(&self, f: impl FnOnce()) -> bool {
        self.state.while_active(f)
    }

    /// Resolves immediately if active, or waits until this token and all ancestors are active.
    pub fn until_active(&self) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        let state = self.state.clone();
        Box::pin(async move {
            let mut rxs = state.chain_receivers();
            loop {
                if !state.is_suspended() {
                    return;
                }
                let mut waited = false;
                for rx in &mut rxs {
                    if *rx.borrow_and_update() {
                        let _ = rx.wait_for(|suspended| !*suspended).await;
                        waited = true;
                        break;
                    }
                }
                if !waited {
                    return;
                }
            }
        })
    }

    /// Wraps `fut` so it is only polled while active, parking at 0% CPU whenever suspended.
    pub fn watch_future<F: Future + Send>(self, fut: F) -> WatchedFuture<F> {
        WatchedFuture {
            inner: Box::pin(fut),
            token: self,
            resuming: None,
        }
    }
}

/// Future returned by [`SuspendToken::watch_future`].
pub struct WatchedFuture<F> {
    inner: Pin<Box<F>>,
    token: SuspendToken,
    resuming: Option<Pin<Box<dyn Future<Output = ()> + Send + 'static>>>,
}

impl<F: Future> Future for WatchedFuture<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.token.is_suspended() {
            let token = self.token.clone();
            let waiter = self.resuming.get_or_insert_with(|| token.until_active());
            if waiter.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.resuming = None;
            if self.token.is_suspended() {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
        } else {
            self.resuming = None;
        }
        self.inner.as_mut().poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn parent_suspend_cascades_and_parks_watched_future() {
        let parent = SuspendGate::new();
        let child = parent.child();
        let token = child.token();

        parent.suspend();
        assert!(token.is_suspended());
        assert!(!token.while_active(|| panic!("must not run while suspended")));

        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_inner = ticks.clone();
        let handle = tokio::spawn(token.watch_future(async move {
            ticks_inner.fetch_add(1, Ordering::SeqCst);
            7
        }));
        tokio::task::yield_now().await;
        assert_eq!(ticks.load(Ordering::SeqCst), 0);
        assert!(!handle.is_finished());

        parent.resume();
        assert_eq!(handle.await.unwrap(), 7);
        assert_eq!(ticks.load(Ordering::SeqCst), 1);
    }
}
