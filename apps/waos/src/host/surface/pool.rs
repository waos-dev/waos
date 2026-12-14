//! Strictly bounded pool of [`HardwareBuffer`] swapchain slots.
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

    pub(super) fn mark_acquired(&self) {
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

/// Strictly bounded ring of [`SwapchainSlot`]s that never allocates past `pool_cap`.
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
    ) -> Result<Option<Arc<SwapchainSlot>>, String> {
        if let Some(slot) = self.slots.iter().find(|s| s.is_reusable(&is_buffer_busy)) {
            slot.mark_acquired();
            return Ok(Some(Arc::clone(slot)));
        }
        if self.slots.len() >= pool_cap {
            return Ok(None);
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
        Ok(Some(slot))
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

    #[test]
    fn bounded_pool_never_exceeds_cap_and_reuses_released_slots() {
        let alloc = CountingAllocator {
            allocations: AtomicUsize::new(0),
        };
        let mut pool = BufferPool::default();
        let cap = 3;

        let mut held = Vec::new();
        for _ in 0..cap {
            let slot = pool
                .acquire(&alloc, 64, 64, cap, |_| false)
                .unwrap()
                .expect("slot available");
            held.push(slot);
        }
        assert_eq!(alloc.allocations.load(Ordering::Acquire), cap);

        // Pool full: returns None (Timeout), never allocates past cap.
        assert!(
            pool.acquire(&alloc, 64, 64, cap, |_| false)
                .unwrap()
                .is_none()
        );
        assert_eq!(alloc.allocations.load(Ordering::Acquire), cap);

        // Slot stays un-reusable while GPU or compositor still holds it.
        let slot0 = held.remove(0);
        slot0.mark_gpu_busy();
        slot0.mark_compositor_held();
        slot0.release_acquired();
        assert!(
            pool.acquire(&alloc, 64, 64, cap, |_| false)
                .unwrap()
                .is_none()
        );

        slot0.mark_gpu_done();
        assert!(
            pool.acquire(&alloc, 64, 64, cap, |_| false)
                .unwrap()
                .is_none()
        );

        // Once both GPU and compositor finish, slot 0 is reused with zero new allocation.
        slot0.release_compositor();
        let reused = pool
            .acquire(&alloc, 64, 64, cap, |_| false)
            .unwrap()
            .expect("reused slot 0");
        assert!(Arc::ptr_eq(&reused, &slot0));
        assert_eq!(alloc.allocations.load(Ordering::Acquire), cap);
    }
}
