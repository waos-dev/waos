//! Hardware buffer pool for a guest surface.
//!
//! Invariant: a buffer is acquired only when no [`BufferLease`] is alive for it and no reader
//! outside the app's device still reads it ([`os::has_pending_reads`]). Each consumer (acquired
//! frame, GPU completion callback, or compositor `released` callback) owns an `Arc<BufferLease>`;
//! the pool keeps only a `Weak<BufferLease>`, so the buffer becomes reusable as soon as its last
//! lease drops on any thread and the compositor's reads are done.

use std::sync::{Arc, Weak};

use waft_embedder::HardwareBuffer;

use crate::host::registry::MAX_FRAMES_IN_FLIGHT;
use crate::os;

/// Maximum buffers retained in the pool while idle: one active draw target, `MAX_FRAMES_IN_FLIGHT`
/// frames in flight, and one buffer on screen. Extra buffers are allocated if all are leased and
/// evicted once idle again.
const RETAINED_BUFFERS: usize = MAX_FRAMES_IN_FLIGHT + 2;

#[derive(Default)]
pub(super) struct BufferPool {
    buffers: Vec<PooledBuffer>,
}

struct PooledBuffer {
    buffer: Arc<dyn HardwareBuffer>,
    lease: Weak<BufferLease>,
}

/// Exclusive lease on a pooled hardware buffer; dropping it returns the buffer to the free set.
pub(super) struct BufferLease;

impl BufferPool {
    /// Returns an idle buffer or allocates a new one via `allocate`, along with its lease.
    /// Evicts excess idle buffers beyond [`RETAINED_BUFFERS`] from the back of the pool.
    pub(super) fn acquire(
        &mut self,
        allocate: impl FnOnce() -> Result<Arc<dyn HardwareBuffer>, String>,
    ) -> Result<(Arc<dyn HardwareBuffer>, Arc<BufferLease>), String> {
        let index = match self.buffers.iter().position(PooledBuffer::is_idle) {
            Some(index) => index,
            None => {
                self.buffers.push(PooledBuffer {
                    buffer: allocate()?,
                    lease: Weak::new(),
                });
                self.buffers.len() - 1
            }
        };
        let lease = Arc::new(BufferLease);
        let pooled = &mut self.buffers[index];
        pooled.lease = Arc::downgrade(&lease);
        let buffer = Arc::clone(&pooled.buffer);
        self.trim_idle(RETAINED_BUFFERS);
        Ok((buffer, lease))
    }

    fn trim_idle(&mut self, limit: usize) {
        while self.buffers.len() > limit {
            let Some(last_idle) = self.buffers.iter().rposition(PooledBuffer::is_idle) else {
                return;
            };
            self.buffers.remove(last_idle);
        }
    }
}

impl PooledBuffer {
    fn is_idle(&self) -> bool {
        self.lease.strong_count() == 0 && !os::has_pending_reads(&*self.buffer)
    }
}

#[cfg(test)]
mod tests {
    use waft_embedder::{HardwareBufferFormat, HardwareBufferUsage};
    use waft_test::MockHardwareBuffer;

    use super::*;

    fn acquire_mock(
        pool: &mut BufferPool,
        allocated: &mut usize,
    ) -> (Arc<dyn HardwareBuffer>, Arc<BufferLease>) {
        pool.acquire(|| {
            *allocated += 1;
            Ok(Arc::new(MockHardwareBuffer {
                width: 64,
                height: 64,
                format: HardwareBufferFormat::Bgra8,
                usage: HardwareBufferUsage::ALL,
            }))
        })
        .unwrap()
    }

    #[test]
    fn reuses_buffer_after_lease_drops() {
        let mut pool = BufferPool::default();
        let mut allocated = 0;
        let (first, lease) = acquire_mock(&mut pool, &mut allocated);

        drop(lease);
        let (again, _lease) = acquire_mock(&mut pool, &mut allocated);

        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(allocated, 1);
    }

    #[test]
    fn allocates_when_all_buffers_are_leased() {
        let mut pool = BufferPool::default();
        let mut allocated = 0;

        let _leases: Vec<_> = (0..RETAINED_BUFFERS + 1)
            .map(|_| acquire_mock(&mut pool, &mut allocated))
            .collect();

        assert_eq!(allocated, RETAINED_BUFFERS + 1);
    }

    #[test]
    fn trims_idle_buffers_above_retained_limit() {
        let mut pool = BufferPool::default();
        let mut allocated = 0;
        let leases: Vec<_> = (0..RETAINED_BUFFERS + 2)
            .map(|_| acquire_mock(&mut pool, &mut allocated))
            .collect();
        drop(leases);

        let (_buffer, _lease) = acquire_mock(&mut pool, &mut allocated);

        assert_eq!(pool.buffers.len(), RETAINED_BUFFERS);
        assert_eq!(allocated, RETAINED_BUFFERS + 2);
    }

    #[test]
    fn retains_leased_buffers_above_retained_limit() {
        let mut pool = BufferPool::default();
        let mut allocated = 0;

        let _leases: Vec<_> = (0..RETAINED_BUFFERS + 2)
            .map(|_| acquire_mock(&mut pool, &mut allocated))
            .collect();

        assert_eq!(pool.buffers.len(), RETAINED_BUFFERS + 2);
    }
}
