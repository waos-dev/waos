//! Deterministic simulated clock for testing or giving a process controlled virtual time.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::watch;

use crate::{MonotonicClock, SystemClock};

#[derive(Clone)]
pub struct SimulatedClock {
    inner: Arc<Inner>,
}

struct Inner {
    mono_nanos: AtomicU64,
    base_unix_nanos: u64,
    tx: watch::Sender<u64>,
}

impl SimulatedClock {
    pub fn new(start_wall: SystemTime) -> Self {
        let base_unix_nanos = start_wall
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        let (tx, _rx) = watch::channel(0);
        Self {
            inner: Arc::new(Inner {
                mono_nanos: AtomicU64::new(0),
                base_unix_nanos,
                tx,
            }),
        }
    }

    /// Advances both monotonic and wall time by `delta`, waking any waiters whose deadline passed.
    pub fn advance(&self, delta: Duration) {
        let delta_nanos = u64::try_from(delta.as_nanos()).unwrap_or(u64::MAX);
        let prev = self
            .inner
            .mono_nanos
            .fetch_add(delta_nanos, Ordering::AcqRel);
        let now = prev.saturating_add(delta_nanos);
        let _ = self.inner.tx.send(now);
    }
}

#[async_trait]
impl MonotonicClock for SimulatedClock {
    fn now_nanos(&self) -> u64 {
        self.inner.mono_nanos.load(Ordering::Acquire)
    }

    fn resolution_nanos(&self) -> u64 {
        1
    }

    async fn wait_until(&self, when_nanos: u64) {
        let mut rx = self.inner.tx.subscribe();
        let _ = rx.wait_for(|&now| now >= when_nanos).await;
    }
}

impl SystemClock for SimulatedClock {
    fn now(&self) -> SystemTime {
        let elapsed = self.now_nanos();
        UNIX_EPOCH + Duration::from_nanos(self.inner.base_unix_nanos.saturating_add(elapsed))
    }

    fn resolution_nanos(&self) -> u64 {
        1
    }
}
