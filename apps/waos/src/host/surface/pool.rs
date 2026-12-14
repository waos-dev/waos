//! Pool of [`HardwareBuffer`] swapchain slots.
//!
//! Each [`SwapchainSlot`] tracks its three independent busy owners — active guest acquire,
//! in-flight GPU work, and compositor scanout — so a buffer is reused only once all three
//! release it (and the OS buffer itself reports idle).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferUsage};

use crate::os;

/// One pooled hardware buffer and its three independent busy owners.
pub(super) struct SwapchainSlot {
    buffer: Arc<dyn HardwareBuffer>,
    acquired: AtomicBool,
    gpu_busy: AtomicBool,
    compositor_held: AtomicBool,
}

impl SwapchainSlot {
    fn new_acquired(buffer: Arc<dyn HardwareBuffer>) -> Arc<Self> {
        Arc::new(Self {
            buffer,
            acquired: AtomicBool::new(true),
            gpu_busy: AtomicBool::new(false),
            compositor_held: AtomicBool::new(false),
        })
    }

    pub(super) fn buffer(&self) -> &Arc<dyn HardwareBuffer> {
        &self.buffer
    }

    fn is_reusable(&self, is_buffer_busy: impl Fn(&Arc<dyn HardwareBuffer>) -> bool) -> bool {
        !self.acquired.load(Ordering::Acquire)
            && !self.gpu_busy.load(Ordering::Acquire)
            && !self.compositor_held.load(Ordering::Acquire)
            && !is_buffer_busy(&self.buffer)
    }

    fn mark_acquired(&self) {
        self.acquired.store(true, Ordering::Release);
    }

    pub(super) fn release_acquired(&self) {
        self.acquired.store(false, Ordering::Release);
    }

    pub(super) fn mark_gpu_busy(&self) {
        self.gpu_busy.store(true, Ordering::Release);
    }

    pub(super) fn mark_gpu_done(&self) {
        self.gpu_busy.store(false, Ordering::Release);
    }

    pub(super) fn is_gpu_busy(&self) -> bool {
        self.gpu_busy.load(Ordering::Acquire)
    }

    pub(super) fn mark_compositor_held(&self) {
        self.compositor_held.store(true, Ordering::Release);
    }

    pub(super) fn release_compositor(&self) {
        self.compositor_held.store(false, Ordering::Release);
    }
}

/// RAII guard that releases a slot's `acquired` flag unless explicitly disarmed.
pub(super) struct AcquireGuard(Option<Arc<SwapchainSlot>>);

impl AcquireGuard {
    pub(super) fn new(slot: Arc<SwapchainSlot>) -> Self {
        Self(Some(slot))
    }

    pub(super) fn slot(&self) -> &Arc<SwapchainSlot> {
        self.0.as_ref().expect("AcquireGuard still armed")
    }

    pub(super) fn disarm(mut self) -> Arc<SwapchainSlot> {
        self.0.take().expect("AcquireGuard still armed")
    }
}

impl Drop for AcquireGuard {
    fn drop(&mut self) {
        if let Some(slot) = &self.0 {
            slot.release_acquired();
        }
    }
}

/// On Apple the next present can release earlier buffers, so the cap limits retention
/// without making a new frame wait for the compositor.
#[derive(Default)]
pub(super) struct BufferPool {
    slots: Vec<Arc<SwapchainSlot>>,
}

impl BufferPool {
    pub(super) fn clear(&mut self) {
        self.slots.clear();
    }

    pub(super) fn acquire(
        &mut self,
        allocator: &dyn HardwareBufferAllocator,
        width: u32,
        height: u32,
        pool_cap: usize,
        is_buffer_busy: impl Fn(&Arc<dyn HardwareBuffer>) -> bool,
    ) -> Result<Arc<SwapchainSlot>, String> {
        if let Some(slot) = self.slots.iter().find(|s| s.is_reusable(&is_buffer_busy)) {
            let slot = Arc::clone(slot);
            slot.mark_acquired();
            self.trim_idle(pool_cap, is_buffer_busy);
            return Ok(slot);
        }
        let buffer = allocator
            .allocate(
                width,
                height,
                os::surface_hardware_buffer_format(),
                HardwareBufferUsage::ALL,
            )
            .map_err(|e| e.to_string())?;
        let slot = SwapchainSlot::new_acquired(buffer);
        self.slots.push(Arc::clone(&slot));
        Ok(slot)
    }

    fn trim_idle(
        &mut self,
        pool_cap: usize,
        is_buffer_busy: impl Fn(&Arc<dyn HardwareBuffer>) -> bool,
    ) {
        let excess = self.slots.len().saturating_sub(pool_cap);
        self.slots
            .extract_if(.., |slot| slot.is_reusable(&is_buffer_busy))
            .take(excess)
            .for_each(drop);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use waft_embedder::HardwareBufferFormat;
    use waft_embedder::image_codecs::{ImageError, ImageErrorKind, ImageFuture};

    use super::*;

    struct StubBuffer;

    impl HardwareBuffer for StubBuffer {
        fn width(&self) -> u32 {
            64
        }

        fn height(&self) -> u32 {
            64
        }

        fn format(&self) -> HardwareBufferFormat {
            HardwareBufferFormat::Bgra8
        }

        fn usage(&self) -> HardwareBufferUsage {
            HardwareBufferUsage::ALL
        }

        fn read_pixels(&self) -> ImageFuture<waft_embedder::valo::PixelBuffer> {
            Box::pin(async { Err(ImageError::new(ImageErrorKind::Unsupported, "stub")) })
        }
    }

    #[derive(Default)]
    struct CountingAllocator {
        allocations: AtomicUsize,
    }

    impl HardwareBufferAllocator for CountingAllocator {
        fn allocate(
            &self,
            _width: u32,
            _height: u32,
            _format: HardwareBufferFormat,
            _usage: HardwareBufferUsage,
        ) -> Result<Arc<dyn HardwareBuffer>, ImageError> {
            self.allocations.fetch_add(1, Ordering::AcqRel);
            Ok(Arc::new(StubBuffer))
        }
    }

    const POOL_CAP: usize = 4;

    fn hold_for_compositor(
        pool: &mut BufferPool,
        allocator: &CountingAllocator,
    ) -> Arc<SwapchainSlot> {
        let slot = pool
            .acquire(allocator, 64, 64, POOL_CAP, |_| false)
            .unwrap();
        slot.mark_compositor_held();
        slot.release_acquired();
        slot
    }

    #[test]
    fn allocates_when_the_compositor_holds_every_slot() {
        let allocator = CountingAllocator::default();
        let mut pool = BufferPool::default();
        for _ in 0..POOL_CAP {
            hold_for_compositor(&mut pool, &allocator);
        }

        pool.acquire(&allocator, 64, 64, POOL_CAP, |_| false)
            .unwrap();

        assert_eq!(allocator.allocations.load(Ordering::Acquire), POOL_CAP + 1);
    }

    #[test]
    fn trims_excess_idle_slots_on_the_next_acquire() {
        let allocator = CountingAllocator::default();
        let mut pool = BufferPool::default();
        let held: Vec<_> = (0..POOL_CAP + 2)
            .map(|_| hold_for_compositor(&mut pool, &allocator))
            .collect();
        for slot in &held {
            slot.release_compositor();
        }

        let reused = pool
            .acquire(&allocator, 64, 64, POOL_CAP, |_| false)
            .unwrap();

        assert_eq!(pool.slots.len(), POOL_CAP);
        assert!(pool.slots.iter().any(|slot| Arc::ptr_eq(slot, &reused)));
        assert_eq!(allocator.allocations.load(Ordering::Acquire), held.len());
    }

    #[test]
    fn reuse_waits_for_both_gpu_and_os_release() {
        let allocator = CountingAllocator::default();
        let mut pool = BufferPool::default();
        let slot = pool
            .acquire(&allocator, 64, 64, POOL_CAP, |_| false)
            .unwrap();
        slot.mark_gpu_busy();
        slot.release_acquired();

        let gpu_busy = pool
            .acquire(&allocator, 64, 64, POOL_CAP, |_| false)
            .unwrap();
        assert!(!Arc::ptr_eq(&gpu_busy, &slot));
        slot.mark_gpu_done();
        let os_busy = pool
            .acquire(&allocator, 64, 64, POOL_CAP, |_| true)
            .unwrap();
        assert!(!Arc::ptr_eq(&os_busy, &slot));

        let reused = pool
            .acquire(&allocator, 64, 64, POOL_CAP, |_| false)
            .unwrap();
        assert!(Arc::ptr_eq(&reused, &slot));
    }
}
