//! Hierarchical live revocation for capabilities.
//!
//! A `RevokeGate` is owned by the controller (e.g. runtime / permission policy).
//! A `RevokeToken` is cloned into capabilities and every sub-capability they derive.
//! Revoking a parent gate immediately revokes all child gates and tokens beneath it.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use futures::Stream;
use tokio::sync::{mpsc, watch};

struct GateState {
    revoked: AtomicBool,
    parent: Option<Arc<GateState>>,
    tx: watch::Sender<bool>,
}

impl GateState {
    fn new(parent: Option<Arc<GateState>>) -> Arc<Self> {
        let already = parent.as_ref().is_some_and(|p| p.is_revoked());
        let (tx, _rx) = watch::channel(already);
        Arc::new(Self {
            revoked: AtomicBool::new(already),
            parent,
            tx,
        })
    }

    fn is_revoked(&self) -> bool {
        if self.revoked.load(Ordering::Acquire) {
            return true;
        }
        if let Some(parent) = &self.parent
            && parent.is_revoked()
        {
            self.revoked.store(true, Ordering::Release);
            return true;
        }
        false
    }

    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        let _ = self.tx.send(true);
    }
}

/// Controller handle that can revoke a capability tree at any time.
#[derive(Clone)]
pub struct RevokeGate {
    state: Arc<GateState>,
}

impl RevokeGate {
    pub fn new() -> Self {
        Self {
            state: GateState::new(None),
        }
    }

    /// Creates a child gate that is revoked if either this gate or the child itself is revoked.
    pub fn child(&self) -> Self {
        Self {
            state: GateState::new(Some(self.state.clone())),
        }
    }

    /// Produces a read-only token carried by capabilities.
    pub fn token(&self) -> RevokeToken {
        RevokeToken {
            state: self.state.clone(),
        }
    }

    /// Immediately revokes this gate and every child gate / token beneath it.
    pub fn revoke(&self) {
        self.state.revoke();
    }

    pub fn is_revoked(&self) -> bool {
        self.state.is_revoked()
    }
}

impl Default for RevokeGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Read-only revocation check carried by capabilities and inherited by derived sub-capabilities.
#[derive(Clone)]
pub struct RevokeToken {
    state: Arc<GateState>,
}

impl RevokeToken {
    /// A token that can never be revoked (for ambient/static capabilities or tests).
    pub fn never() -> Self {
        Self {
            state: GateState::new(None),
        }
    }

    /// Derives a child `RevokeGate` beneath this token: revoking either any ancestor of `self`
    /// or the returned gate invalidates tokens minted from the child gate.
    pub fn child_gate(&self) -> RevokeGate {
        RevokeGate {
            state: GateState::new(Some(self.state.clone())),
        }
    }

    /// Fast lock-free check used on every capability operation.
    #[inline]
    pub fn is_revoked(&self) -> bool {
        self.state.is_revoked()
    }

    /// Resolves when this token (or any ancestor gate) is revoked.
    pub async fn wait_revoked(&self) {
        if self.is_revoked() {
            return;
        }
        let futures = self.ancestor_receivers().into_iter().map(|mut rx| {
            Box::pin(async move {
                let _ = rx.wait_for(|&revoked| revoked).await;
            })
        });
        let _ = futures::future::select_all(futures).await;
    }

    /// Wraps a `watch::Receiver` into a live-revocable coalescing change stream (`Item = ()`).
    ///
    /// Multiple rapid updates coalesce into a single notification; revoking this token (or any
    /// ancestor gate) immediately terminates the stream.
    pub fn watch<T: Send + Sync + 'static>(&self, rx: watch::Receiver<T>) -> WatchStream {
        WatchStream::new(rx, self.clone())
    }

    /// Wraps an `mpsc::UnboundedReceiver` into a live-revocable ordered event stream.
    ///
    /// Revoking this token (or any ancestor gate) immediately terminates the stream.
    pub fn channel<T>(&self, rx: mpsc::UnboundedReceiver<T>) -> RevocableReceiver<T> {
        RevocableReceiver::new(rx, self.clone())
    }

    fn ancestor_receivers(&self) -> Vec<watch::Receiver<bool>> {
        let mut rxs = Vec::new();
        let mut cursor = Some(self.state.clone());
        while let Some(node) = cursor {
            rxs.push(node.tx.subscribe());
            cursor = node.parent.clone();
        }
        rxs
    }
}

fn revoke_future(revoke: RevokeToken) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        revoke.wait_revoked().await;
    })
}

/// Live-revocable coalescing change stream backed by a `tokio::sync::watch::Receiver`.
pub struct WatchStream {
    inner: Pin<Box<dyn Stream<Item = ()> + Send>>,
    revoke: RevokeToken,
    revoked: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl WatchStream {
    pub fn new<T: Send + Sync + 'static>(rx: watch::Receiver<T>, revoke: RevokeToken) -> Self {
        let inner = Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.changed().await.ok().map(|()| ((), rx))
        }));
        Self {
            inner,
            revoked: revoke_future(revoke.clone()),
            revoke,
        }
    }

    pub async fn next(&mut self) -> Option<()> {
        poll_fn(|cx| Pin::new(&mut *self).poll_next(cx)).await
    }
}

impl Stream for WatchStream {
    type Item = ();

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<()>> {
        let this = self.get_mut();
        if this.revoke.is_revoked() || this.revoked.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        this.inner.as_mut().poll_next(cx)
    }
}

/// Live-revocable ordered event stream backed by a `tokio::sync::mpsc::UnboundedReceiver`.
pub struct RevocableReceiver<T> {
    rx: mpsc::UnboundedReceiver<T>,
    revoke: RevokeToken,
    revoked: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl<T> RevocableReceiver<T> {
    pub fn new(rx: mpsc::UnboundedReceiver<T>, revoke: RevokeToken) -> Self {
        Self {
            rx,
            revoked: revoke_future(revoke.clone()),
            revoke,
        }
    }

    pub async fn next(&mut self) -> Option<T> {
        poll_fn(|cx| Pin::new(&mut *self).poll_next(cx)).await
    }
}

impl<T> Unpin for RevocableReceiver<T> {}

impl<T> Stream for RevocableReceiver<T> {
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let this = self.get_mut();
        if this.revoke.is_revoked() || this.revoked.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        this.rx.poll_recv(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn watch_stream_coalesces_updates_and_ends_on_revoke() {
        let gate = RevokeGate::new();
        let tx = watch::Sender::new(0u64);
        let mut stream = gate.token().watch(tx.subscribe());

        tx.send_modify(|v| *v += 1);
        tx.send_modify(|v| *v += 1);
        assert_eq!(stream.next().await, Some(()));

        let waiter = tokio::spawn(async move { stream.next().await });
        tokio::task::yield_now().await;
        gate.revoke();
        assert_eq!(waiter.await.unwrap(), None);
    }

    #[tokio::test]
    async fn revocable_receiver_delivers_in_order_and_ends_on_revoke() {
        let gate = RevokeGate::new();
        let (tx, rx) = mpsc::unbounded_channel();
        let mut stream = gate.token().channel(rx);

        tx.send(1).unwrap();
        tx.send(2).unwrap();
        assert_eq!(stream.next().await, Some(1));
        assert_eq!(stream.next().await, Some(2));

        let waiter = tokio::spawn(async move { stream.next().await });
        tokio::task::yield_now().await;
        gate.revoke();
        assert_eq!(waiter.await.unwrap(), None);
    }
}
