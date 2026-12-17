//! [`SurfaceTarget`] backed by hardware buffers imported into the app's GPU device and handed to
//! a Waft [`CompositionLayer`] once GPU work completes.
//!
//! - [`pool`]: hardware buffer pool tracked by `BufferLease` lifetimes.
//! - [`presenter`]: per-surface thread that waits for GPU completion and presents to the layer.
//!
//! A frame's buffer is GPU memory the compositor imports with no copy where the configured device
//! imports it, and shared memory the frame is read back into otherwise ([`FrameAllocators`]).
//!
//! Invariant: `current_texture` never blocks on the GPU or compositor. It reuses an idle buffer or
//! allocates a new one, while `FrameScheduler` paces the app by gating frame ticks at
//! `MAX_FRAMES_IN_FLIGHT`; `SurfaceConfiguration::desired_maximum_frame_latency` is ignored.
//! OS-specific buffer and GPU interop lives in [`crate::os`].

mod pool;
mod presenter;

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use waft_embedder::{
    CompositionLayer, HardwareBuffer, HardwareBufferAllocator, HardwareBufferUsage, PlatformRef,
};
use waos_cap_gpu::{Gpu, GpuObject, SurfaceFrame, SurfaceTarget};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::present::{ConfigureSurfaceError, SurfaceError};
use wgpu_types::{
    CompositeAlphaMode, DisplayHdrInfo, PresentMode, SurfaceCapabilities, SurfaceConfiguration,
    SurfaceStatus, TextureFormat, TextureUsages,
};

use self::pool::{BufferLease, BufferPool};
use self::presenter::{FramePresenter, PendingFrame};
use super::registry::FrameInFlight;
use crate::os::{self, SurfaceRelease, SurfaceTextureSpec};

/// GPU swapchain target backed by a Waft [`CompositionLayer`] and [`HardwareBufferAllocator`].
pub struct CompositionSurfaceTarget {
    gpu: Arc<Gpu>,
    allocators: FrameAllocators,
    presenter: FramePresenter,
    counts: Arc<FrameCounts>,
    occluded: AtomicBool,
    state: Mutex<SwapchainState>,
}

#[derive(Default)]
struct SwapchainState {
    config: Option<SwapchainConfig>,
    pool: BufferPool,
    acquired: Option<AcquiredFrame>,
}

/// What a surface's frames are allocated from on this platform: GPU memory the compositor imports
/// with no copy, and shared memory it maps, which a frame is read back into from a device that
/// imports no GPU memory.
pub struct FrameAllocators {
    gpu_memory: Option<Arc<dyn HardwareBufferAllocator>>,
    shared_memory: Option<Arc<dyn HardwareBufferAllocator>>,
}

impl FrameAllocators {
    /// The platform's allocators; `None` where it allocates no buffer its compositor shows.
    pub fn of(platform: &PlatformRef) -> Option<Self> {
        let allocators = Self {
            gpu_memory: os::hardware_buffer_allocator(platform),
            shared_memory: os::shared_memory_allocator(platform),
        };
        (allocators.gpu_memory.is_some() || allocators.shared_memory.is_some())
            .then_some(allocators)
    }

    /// The allocator of frames drawn on `device`: GPU memory where the device imports it, shared
    /// memory otherwise; `None` where neither is offered.
    fn for_device(
        &self,
        gpu: &Global,
        device: DeviceId,
    ) -> Option<Arc<dyn HardwareBufferAllocator>> {
        self.gpu_memory
            .as_ref()
            .filter(|_| os::device_imports_gpu_memory(gpu, device))
            .or(self.shared_memory.as_ref())
            .cloned()
    }
}

/// Active surface configuration, retaining device and queue references while frames are in flight.
#[derive(Clone)]
struct SwapchainConfig {
    device: Arc<GpuObject<DeviceId>>,
    queue: Arc<GpuObject<QueueId>>,
    allocator: Arc<dyn HardwareBufferAllocator>,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
    view_formats: Vec<TextureFormat>,
}

/// Frame acquired by `current_texture` until it is presented or retired.
struct AcquiredFrame {
    texture: Arc<GpuObject<TextureId>>,
    buffer: Arc<dyn HardwareBuffer>,
    lease: Arc<BufferLease>,
}

/// Per-surface frame counters for diagnostics.
#[derive(Default)]
struct FrameCounts {
    presented_frames: AtomicU64,
    skipped_acquires: AtomicU64,
}

/// Reason `current_texture` could not return a drawable texture.
enum AcquireError {
    NotConfigured,
    /// Host GPU is suspended; the app will retry once resumed.
    GpuSuspended,
    AllocateFailed(String),
    ImportFailed(String),
    QueueAcquireFailed(String),
}

/// GPU submission was rejected because the host GPU is suspended.
struct GpuSuspended;

impl CompositionSurfaceTarget {
    pub fn new(
        gpu: Arc<Gpu>,
        layer: Arc<dyn CompositionLayer>,
        allocators: FrameAllocators,
    ) -> Self {
        let counts = Arc::new(FrameCounts::default());
        Self {
            gpu,
            allocators,
            presenter: FramePresenter::start(layer, Arc::clone(&counts)),
            counts,
            occluded: AtomicBool::new(false),
            state: Mutex::default(),
        }
    }

    /// Updates whether the owning view is currently occluded or suspended.
    pub fn set_occluded(&self, occluded: bool) {
        self.occluded.store(occluded, Ordering::Release);
    }

    /// Total frames handed to the compositor layer.
    pub fn presented_frames(&self) -> u64 {
        self.counts.presented_frames.load(Ordering::Relaxed)
    }

    /// Total `current_texture` calls that returned no texture (occluded, suspended, or error).
    pub fn skipped_acquires(&self) -> u64 {
        self.counts.skipped_acquires.load(Ordering::Relaxed)
    }

    /// Queues the currently acquired frame for compositor presentation once its GPU work finishes,
    /// keeping `frame_in_flight` alive until presentation completes or is skipped.
    pub fn present(&self, frame_in_flight: FrameInFlight) {
        let (frame, config) = {
            let mut state = self.lock_state();
            let (Some(frame), Some(config)) = (state.acquired.take(), state.config.clone()) else {
                return;
            };
            (frame, config)
        };
        let AcquiredFrame {
            texture,
            buffer,
            lease,
        } = frame;
        let Ok(release) = self.submit_for_compositor(&texture, &buffer, &config) else {
            return;
        };
        drop(texture);
        self.presenter.present(PendingFrame {
            device: config.device,
            submission: release.submission,
            readback: release.readback,
            buffer,
            lease,
            frame_in_flight,
        });
    }

    fn lock_state(&self) -> MutexGuard<'_, SwapchainState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Releases the texture for compositor handover where required, or flushes pending queue work.
    fn submit_for_compositor(
        &self,
        texture: &GpuObject<TextureId>,
        buffer: &Arc<dyn HardwareBuffer>,
        config: &SwapchainConfig,
    ) -> Result<SurfaceRelease, GpuSuspended> {
        let mut release = None;
        self.gpu.while_allowed(&mut || {
            release = Some(release_or_flush(
                self.gpu.instance(),
                config,
                texture.id(),
                buffer,
            ));
        });
        release.ok_or(GpuSuspended)
    }

    /// Acquires an idle or newly allocated hardware buffer and imports it as the active frame.
    fn acquire_texture(
        &self,
        state: &mut SwapchainState,
    ) -> Result<Arc<GpuObject<TextureId>>, AcquireError> {
        self.retire_acquired(state);
        let config = state.config.as_ref().ok_or(AcquireError::NotConfigured)?;
        if self.gpu.is_suspended() {
            return Err(AcquireError::GpuSuspended);
        }
        let (buffer, lease) = state
            .pool
            .acquire(|| self.allocate(config))
            .map_err(AcquireError::AllocateFailed)?;
        let texture = self.import(&buffer, config)?;
        state.acquired = Some(AcquiredFrame {
            texture: Arc::clone(&texture),
            buffer,
            lease,
        });
        Ok(texture)
    }

    fn allocate(&self, config: &SwapchainConfig) -> Result<Arc<dyn HardwareBuffer>, String> {
        config
            .allocator
            .allocate(
                config.width,
                config.height,
                os::surface_hardware_buffer_format(),
                HardwareBufferUsage::ALL,
            )
            .map_err(|err| err.to_string())
    }

    /// Imports `buffer` onto the configured device and acquires queue ownership where required.
    fn import(
        &self,
        buffer: &Arc<dyn HardwareBuffer>,
        config: &SwapchainConfig,
    ) -> Result<Arc<GpuObject<TextureId>>, AcquireError> {
        let instance = self.gpu.instance();
        let texture_id = os::import_hardware_buffer_texture(
            instance,
            config.device.id(),
            buffer,
            &config.texture_spec(),
        )
        .map_err(AcquireError::ImportFailed)?;
        let texture = Arc::new(GpuObject::new(texture_id, instance));
        let mut acquired = Ok(());
        let allowed = self.gpu.while_allowed(&mut || {
            acquired = os::acquire_surface_texture(
                instance,
                config.device.id(),
                config.queue.id(),
                texture_id,
                buffer,
                config.usage,
            );
        });
        if !allowed {
            return Err(AcquireError::GpuSuspended);
        }
        acquired.map_err(AcquireError::QueueAcquireFailed)?;
        Ok(texture)
    }

    fn retire_acquired(&self, state: &mut SwapchainState) {
        if let (Some(frame), Some(config)) = (state.acquired.take(), &state.config) {
            self.retire_frame(frame, &config.queue);
        }
    }

    /// Retires an unpresented frame, holding its lease until already-submitted GPU work finishes.
    /// If the GPU is suspended (and already drained), the lease drops immediately.
    fn retire_frame(&self, frame: AcquiredFrame, queue: &GpuObject<QueueId>) {
        let mut lease = Some(frame.lease);
        self.gpu.while_allowed(&mut || {
            let lease = lease.take();
            self.gpu
                .instance()
                .queue_on_submitted_work_done(queue.id(), Box::new(move || drop(lease)));
        });
    }

    fn record_skipped_acquire(&self) {
        self.counts.skipped_acquires.fetch_add(1, Ordering::Relaxed);
    }
}

impl SwapchainConfig {
    fn new(
        device: &Arc<GpuObject<DeviceId>>,
        queue: &Arc<GpuObject<QueueId>>,
        allocator: Arc<dyn HardwareBufferAllocator>,
        configuration: &SurfaceConfiguration<Vec<TextureFormat>>,
    ) -> Self {
        Self {
            device: Arc::clone(device),
            queue: Arc::clone(queue),
            allocator,
            width: configuration.width,
            height: configuration.height,
            format: configuration.format,
            usage: configuration.usage,
            view_formats: configuration.view_formats.clone(),
        }
    }

    /// Hardware buffers use a fixed OS pixel format, so their allocator and size alone determine
    /// whether pooled buffers serve another configuration.
    fn shares_buffers_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.allocator, &other.allocator)
            && (self.width, self.height) == (other.width, other.height)
    }

    fn texture_spec(&self) -> SurfaceTextureSpec<'_> {
        SurfaceTextureSpec {
            width: self.width,
            height: self.height,
            format: self.format,
            usage: self.usage,
            view_formats: &self.view_formats,
        }
    }
}

impl AcquireError {
    fn into_result(self) -> Result<Result<SurfaceFrame, SurfaceError>, String> {
        match self {
            AcquireError::NotConfigured => Ok(Err(SurfaceError::NotConfigured)),
            AcquireError::GpuSuspended => Ok(Ok(empty_frame(SurfaceStatus::Timeout))),
            AcquireError::AllocateFailed(reason) => Err(reason),
            AcquireError::ImportFailed(_) | AcquireError::QueueAcquireFailed(_) => {
                Ok(Err(SurfaceError::Invalid))
            }
        }
    }
}

impl fmt::Display for AcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AcquireError::NotConfigured => f.write_str("surface is not configured"),
            AcquireError::GpuSuspended => f.write_str("GPU is suspended"),
            AcquireError::AllocateFailed(reason) => {
                write!(f, "hardware buffer allocation failed: {reason}")
            }
            AcquireError::ImportFailed(reason) => {
                write!(f, "hardware buffer texture import failed: {reason}")
            }
            AcquireError::QueueAcquireFailed(reason) => {
                write!(f, "surface texture queue acquire failed: {reason}")
            }
        }
    }
}

fn empty_frame(status: SurfaceStatus) -> SurfaceFrame {
    SurfaceFrame {
        status,
        texture: None,
    }
}

fn release_or_flush(
    instance: &Arc<Global>,
    config: &SwapchainConfig,
    texture: TextureId,
    buffer: &Arc<dyn HardwareBuffer>,
) -> SurfaceRelease {
    let (device, queue) = (config.device.id(), config.queue.id());
    let flush = || SurfaceRelease {
        submission: instance.queue_submit(queue, &[]).ok(),
        readback: None,
    };
    match os::release_surface_texture(instance, device, queue, texture, buffer, config.usage) {
        Ok(SurfaceRelease {
            submission: None,
            readback: None,
        }) => flush(),
        Ok(release) => release,
        Err(err) => {
            tracing::warn!("surface texture handover release failed: {err}");
            flush()
        }
    }
}

impl SurfaceTarget for CompositionSurfaceTarget {
    fn capabilities(&self, _instance: &Global, _adapter: AdapterId) -> SurfaceCapabilities {
        SurfaceCapabilities {
            formats: os::surface_texture_formats().to_vec(),
            present_modes: vec![PresentMode::Fifo],
            alpha_modes: vec![
                CompositeAlphaMode::PreMultiplied,
                CompositeAlphaMode::Opaque,
            ],
            usages: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST
                | TextureUsages::TEXTURE_BINDING,
            ..SurfaceCapabilities::default()
        }
    }

    fn configure(
        &self,
        device: &Arc<GpuObject<DeviceId>>,
        queue: &Arc<GpuObject<QueueId>>,
        configuration: &SurfaceConfiguration<Vec<TextureFormat>>,
    ) -> Result<Result<(), ConfigureSurfaceError>, String> {
        let Some(allocator) = self.allocators.for_device(self.gpu.instance(), device.id()) else {
            return Ok(Err(ConfigureSurfaceError::UnsupportedQueueFamily));
        };
        let next = SwapchainConfig::new(device, queue, allocator, configuration);
        let mut state = self.lock_state();
        self.retire_acquired(&mut state);
        if !state
            .config
            .as_ref()
            .is_some_and(|config| config.shares_buffers_with(&next))
        {
            state.pool = BufferPool::default();
        }
        state.config = Some(next);
        Ok(Ok(()))
    }

    fn current_texture(&self) -> Result<Result<SurfaceFrame, SurfaceError>, String> {
        if self.occluded.load(Ordering::Acquire) {
            self.record_skipped_acquire();
            return Ok(Ok(empty_frame(SurfaceStatus::Occluded)));
        }
        let mut state = self.lock_state();
        match self.acquire_texture(&mut state) {
            Ok(texture) => Ok(Ok(SurfaceFrame {
                status: SurfaceStatus::Good,
                texture: Some(texture),
            })),
            Err(err) => {
                self.record_skipped_acquire();
                if !matches!(err, AcquireError::GpuSuspended) {
                    tracing::warn!("surface frame acquire failed: {err}");
                }
                err.into_result()
            }
        }
    }

    fn discard(&self) -> Result<(), String> {
        self.retire_acquired(&mut self.lock_state());
        Ok(())
    }

    fn hdr_info(&self, _instance: &Global, _adapter: AdapterId) -> DisplayHdrInfo {
        DisplayHdrInfo::default()
    }
}
