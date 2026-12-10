//! Hierarchical live revocation for capabilities.
//!
//! A `RevokeGate` is owned by the controller (e.g. runtime / permission policy).
//! A `RevokeToken` is cloned into capabilities and every sub-capability they derive.
//! Revoking a parent gate immediately revokes all child gates and tokens beneath it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;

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
