//! Runner-agnostic clock capabilities.
//!
//! Provides both `HostClock` (real wall/monotonic time) and `SimulatedClock` (deterministic
//! time controlled by the caller, demonstrating swappable capability providers).

mod host;
mod simulated;

use std::time::SystemTime;

use async_trait::async_trait;

pub use host::HostClock;
pub use simulated::SimulatedClock;

/// A monotonic clock measuring nanoseconds since an arbitrary starting epoch.
#[async_trait]
pub trait MonotonicClock: Send + Sync + 'static {
    fn now_nanos(&self) -> u64;
    fn resolution_nanos(&self) -> u64;
    async fn wait_until(&self, when_nanos: u64);

    async fn wait_for(&self, duration_nanos: u64) {
        let target = self.now_nanos().saturating_add(duration_nanos);
        self.wait_until(target).await;
    }
}

/// A wall-clock reporting UTC `SystemTime`.
pub trait SystemClock: Send + Sync + 'static {
    fn now(&self) -> SystemTime;
    fn resolution_nanos(&self) -> u64;
}
