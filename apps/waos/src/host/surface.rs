//! Platform-agnostic `SurfaceTarget` presenting guest `wgpu-core` frames onto a Waft
//! [`CompositionLayer`] via a ring of [`HardwareBuffer`]s.
//!
//! All OS-specific buffer/GPU interop lives in [`crate::os`]; this file has zero `#[cfg]` and
//! zero `unsafe`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use waft_embedder::{
    CompositionLayer, HardwareBuffer, HardwareBufferAllocator, HardwareBufferUsage,
};
use waos_cap_gpu::{Gpu, GpuObject, SurfaceFrame, SurfaceTarget};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::present::{ConfigureSurfaceError, SurfaceError};
use wgpu_types::{
    CompositeAlphaMode, DisplayHdrInfo, PollType, PresentMode, SurfaceCapabilities,
    SurfaceConfiguration, SurfaceStatus, TextureFormat, TextureUsages,
};

use crate::os::{self, SurfaceTextureSpec};

const MAX_POOL_BUFFERS: usize = 6;
const PRESENT_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

struct ConfiguredSwapchain {
    device_id: DeviceId,
    queue_id: QueueId,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
    view_formats: Vec<TextureFormat>,
}

struct PoolSlot {
    buffer: Arc<dyn HardwareBuffer>,
    in_use: Arc<AtomicBool>,
}

struct AcquiredFrame {
    buffer: Arc<dyn HardwareBuffer>,
    texture: Arc<GpuObject<TextureId>>,
    usage: TextureUsages,
    in_use: Arc<AtomicBool>,
}

#[derive(Default)]
struct SwapchainState {
    config: Option<ConfiguredSwapchain>,
    pool: Vec<PoolSlot>,
    current: Option<AcquiredFrame>,
}

struct PresentJob {
    frame: AcquiredFrame,
    device_id: DeviceId,
    submission_index: Option<wgpu_core::SubmissionIndex>,
}

/// GPU swapchain target backed by a Waft [`CompositionLayer`] and [`HardwareBufferAllocator`].
pub struct CompositionSurfaceTarget {
    gpu: Arc<Gpu>,
    layer: Arc<dyn CompositionLayer>,
    allocator: Arc<dyn HardwareBufferAllocator>,
    occluded: AtomicBool,
    state: Mutex<SwapchainState>,
    presenter: Mutex<Option<mpsc::Sender<PresentJob>>>,
}

impl CompositionSurfaceTarget {
    pub fn new(
        gpu: Arc<Gpu>,
        layer: Arc<dyn CompositionLayer>,
        allocator: Arc<dyn HardwareBufferAllocator>,
    ) -> Self {
        Self {
            gpu,
            layer,
            allocator,
            occluded: AtomicBool::new(false),
            state: Mutex::new(SwapchainState::default()),
            presenter: Mutex::new(None),
        }
    }

    /// Updates whether the owning view is currently occluded or suspended.
    pub fn set_occluded(&self, occluded: bool) {
        self.occluded.store(occluded, Ordering::Release);
    }

    /// Submits pending writes and enqueues the acquired hardware buffer onto this surface's
    /// in-order presenter thread, returning immediately so the guest is never stalled by GPU wait.
    pub fn present(&self) {
        let (frame, device_id, queue_id) = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(frame) = state.current.take() else {
                return;
            };
            let Some(cfg) = &state.config else {
                frame.in_use.store(false, Ordering::Release);
                return;
            };
            (frame, cfg.device_id, cfg.queue_id)
        };

        let instance = self.gpu.instance();
        let mut submission_index = None;
        let allowed = self.gpu.while_allowed(&mut || {
            submission_index = match os::release_surface_texture(
                instance,
                device_id,
                queue_id,
                frame.texture.id(),
                frame.usage,
            ) {
                Ok(Some(idx)) => Some(idx),
                Ok(None) => instance.queue_submit(queue_id, &[]).ok(),
                Err(err) => {
                    tracing::warn!("surface texture handover release failed: {err}");
                    instance.queue_submit(queue_id, &[]).ok()
                }
            };
        });
        if !allowed {
            frame.in_use.store(false, Ordering::Release);
            return;
        }

        let tx = {
            let mut guard = self.presenter.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .get_or_insert_with(|| spawn_presenter_thread(self.gpu.clone(), self.layer.clone()))
                .clone()
        };

        let job = PresentJob {
            frame,
            device_id,
            submission_index,
        };
        if let Err(err) = tx.send(job) {
            tracing::warn!("surface presenter thread exited; dropping frame");
            err.0.frame.in_use.store(false, Ordering::Release);
        }
    }
}

fn spawn_presenter_thread(
    gpu: Arc<Gpu>,
    layer: Arc<dyn CompositionLayer>,
) -> mpsc::Sender<PresentJob> {
    let (tx, rx) = mpsc::channel::<PresentJob>();
    let spawned = thread::Builder::new()
        .name("waos-surface-present".to_owned())
        .spawn(move || {
            for job in rx {
                let poll = gpu.instance().device_poll(
                    job.device_id,
                    PollType::Wait {
                        submission_index: job.submission_index,
                        timeout: Some(PRESENT_WAIT_TIMEOUT),
                    },
                );
                drop(job.frame.texture);
                if gpu.is_suspended() {
                    job.frame.in_use.store(false, Ordering::Release);
                    continue;
                }
                match poll {
                    Ok(_) => {
                        let release_flag = job.frame.in_use;
                        layer.present(
                            job.frame.buffer,
                            Vec::new(),
                            Box::new(move || release_flag.store(false, Ordering::Release)),
                        );
                    }
                    Err(err) => {
                        tracing::warn!("skipping frame present after GPU wait failed: {err}");
                        job.frame.in_use.store(false, Ordering::Release);
                    }
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("failed to spawn surface presenter thread: {err}");
    }
    tx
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
        device_id: DeviceId,
        queue_id: QueueId,
        configuration: &SurfaceConfiguration<Vec<TextureFormat>>,
    ) -> Result<Result<(), ConfigureSurfaceError>, String> {
        if configuration.width == 0 || configuration.height == 0 {
            return Ok(Err(ConfigureSurfaceError::ZeroArea));
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let dims_changed = state.config.as_ref().is_none_or(|prev| {
            prev.width != configuration.width || prev.height != configuration.height
        });
        if dims_changed {
            state.pool.clear();
        }
        if let Some(prev) = state.current.take() {
            prev.in_use.store(false, Ordering::Release);
        }
        state.config = Some(ConfiguredSwapchain {
            device_id,
            queue_id,
            width: configuration.width,
            height: configuration.height,
            format: configuration.format,
            usage: configuration.usage,
            view_formats: configuration.view_formats.clone(),
        });
        Ok(Ok(()))
    }

    fn current_texture(&self) -> Result<Result<SurfaceFrame, SurfaceError>, String> {
        if self.occluded.load(Ordering::Acquire) {
            return Ok(Ok(SurfaceFrame {
                status: SurfaceStatus::Occluded,
                texture: None,
            }));
        }
        if self.gpu.is_suspended() {
            return Ok(Ok(SurfaceFrame {
                status: SurfaceStatus::Timeout,
                texture: None,
            }));
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = state.current.take() {
            prev.in_use.store(false, Ordering::Release);
        }
        let Some(cfg) = &state.config else {
            return Ok(Err(SurfaceError::Invalid));
        };

        let (width, height, device_id, queue_id, format, usage, view_formats) = (
            cfg.width,
            cfg.height,
            cfg.device_id,
            cfg.queue_id,
            cfg.format,
            cfg.usage,
            cfg.view_formats.clone(),
        );

        let (buffer, in_use) = match acquire_slot(&mut state.pool, &*self.allocator, width, height)
        {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!("failed to allocate hardware buffer ({width}x{height}): {err}");
                return Ok(Err(SurfaceError::Invalid));
            }
        };

        let spec = SurfaceTextureSpec {
            width,
            height,
            format,
            usage,
            view_formats: &view_formats,
        };
        let instance = self.gpu.instance();
        let texture_id =
            match os::import_hardware_buffer_texture(instance, device_id, &buffer, &spec) {
                Ok(id) => id,
                Err(err) => {
                    in_use.store(false, Ordering::Release);
                    tracing::warn!("failed to import hardware buffer as wgpu texture: {err}");
                    return Ok(Err(SurfaceError::Invalid));
                }
            };
        let texture = Arc::new(GpuObject::new(texture_id, instance));
        let mut acquire_res = Ok(());
        let allowed = self.gpu.while_allowed(&mut || {
            acquire_res =
                os::acquire_surface_texture(instance, device_id, queue_id, texture_id, usage);
        });
        if !allowed {
            in_use.store(false, Ordering::Release);
            return Ok(Ok(SurfaceFrame {
                status: SurfaceStatus::Timeout,
                texture: None,
            }));
        }
        if let Err(err) = acquire_res {
            in_use.store(false, Ordering::Release);
            tracing::warn!("surface texture handover acquire failed: {err}");
            return Ok(Err(SurfaceError::Invalid));
        }

        state.current = Some(AcquiredFrame {
            buffer,
            texture: texture.clone(),
            usage,
            in_use,
        });
        Ok(Ok(SurfaceFrame {
            status: SurfaceStatus::Good,
            texture: Some(texture),
        }))
    }

    fn discard(&self) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = state.current.take() {
            prev.in_use.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn hdr_info(&self, _instance: &Global, _adapter: AdapterId) -> DisplayHdrInfo {
        DisplayHdrInfo::default()
    }
}

fn acquire_slot(
    pool: &mut Vec<PoolSlot>,
    allocator: &dyn HardwareBufferAllocator,
    width: u32,
    height: u32,
) -> Result<(Arc<dyn HardwareBuffer>, Arc<AtomicBool>), String> {
    if let Some(slot) = pool
        .iter()
        .find(|s| !s.in_use.load(Ordering::Acquire) && !os::is_hardware_buffer_busy(&s.buffer))
    {
        slot.in_use.store(true, Ordering::Release);
        return Ok((slot.buffer.clone(), slot.in_use.clone()));
    }

    let buffer = allocator
        .allocate(
            width,
            height,
            os::surface_hardware_buffer_format(),
            HardwareBufferUsage::ALL,
        )
        .map_err(|e| e.to_string())?;
    let in_use = Arc::new(AtomicBool::new(true));
    if pool.len() < MAX_POOL_BUFFERS {
        pool.push(PoolSlot {
            buffer: buffer.clone(),
            in_use: in_use.clone(),
        });
    }
    Ok((buffer, in_use))
}
