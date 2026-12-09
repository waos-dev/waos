//! Host-backed monotonic and system clocks.

use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use tokio::time::Instant;

use crate::{MonotonicClock, SystemClock};

/// Real clock backed by Tokio's monotonic timer and `std::time::SystemTime`.
#[derive(Clone)]
pub struct HostClock {
    origin: Instant,
}

impl HostClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for HostClock {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MonotonicClock for HostClock {
    fn now_nanos(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    fn resolution_nanos(&self) -> u64 {
        1
    }

    async fn wait_until(&self, when_nanos: u64) {
        let now = self.now_nanos();
        if when_nanos <= now {
            return;
        }
        let target = self.origin + Duration::from_nanos(when_nanos);
        tokio::time::sleep_until(target).await;
    }
}

impl SystemClock for HostClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn resolution_nanos(&self) -> u64 {
        1
    }
}
