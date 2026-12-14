//! Platform-agnostic bounded FIFO `SurfaceTarget` presenting guest `wgpu-core` frames onto a Waft
//! [`CompositionLayer`] via a fixed ring of [`HardwareBuffer`]s.
//!
//! Responsibilities are split across three focused pieces:
//! - [`pool`]: strictly bounded [`HardwareBuffer`] ring (`SwapchainSlot` + `BufferPool`).
//! - [`presenter`]: compositor handover (`FramePresenter`: direct on Apple, bounded worker else).
//! - This module: `SurfaceTarget` orchestration, FIFO frame-latency backpressure, and safe
//!   retirement of unpresented frames.
//!
//! All OS-specific buffer/GPU interop lives in [`crate::os`]; this module has zero `#[cfg]` and
//! zero `unsafe`.

mod pool;
mod presenter;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use waft_embedder::{CompositionLayer, HardwareBufferAllocator};
use waos_cap_gpu::{Gpu, GpuObject, SurfaceFrame, SurfaceTarget};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::present::{ConfigureSurfaceError, SurfaceError};
use wgpu_types::{
    CompositeAlphaMode, DisplayHdrInfo, PollStatus, PollType, PresentMode, SurfaceCapabilities,
    SurfaceConfiguration, SurfaceStatus, TextureFormat, TextureUsages,
};

use self::pool::{AcquireGuard, BufferPool, SwapchainSlot};
use self::presenter::FramePresenter;
use crate::os::{self, SurfaceTextureSpec};

const MIN_FRAME_LATENCY: usize = 1;
const MAX_FRAME_LATENCY: usize = 3;
const DEFAULT_FRAME_LATENCY: usize = 2;
const ACQUIRE_WAIT_TIMEOUT: Duration = Duration::from_millis(100);

fn empty_frame(status: SurfaceStatus) -> SurfaceFrame {
    SurfaceFrame {
        status,
        texture: None,
    }
}

#[derive(Clone)]
struct SwapchainConfig {
    device_id: DeviceId,
    queue_id: QueueId,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
    view_formats: Vec<TextureFormat>,
    max_frame_latency: usize,
    pool_cap: usize,
}

impl SwapchainConfig {
    fn from_surface_config(
        device_id: DeviceId,
        queue_id: QueueId,
        cfg: &SurfaceConfiguration<Vec<TextureFormat>>,
    ) -> Self {
        let latency = if cfg.desired_maximum_frame_latency == 0 {
            DEFAULT_FRAME_LATENCY
        } else {
            (cfg.desired_maximum_frame_latency as usize).clamp(MIN_FRAME_LATENCY, MAX_FRAME_LATENCY)
        };
        Self {
            device_id,
            queue_id,
            width: cfg.width,
            height: cfg.height,
            format: cfg.format,
            usage: cfg.usage,
            view_formats: cfg.view_formats.clone(),
            max_frame_latency: latency,
            pool_cap: os::surface_pool_capacity(latency),
        }
    }

    fn matches_layout(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.format == other.format
            && self.device_id == other.device_id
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

struct AcquiredFrame {
    slot: Arc<SwapchainSlot>,
    texture: Arc<GpuObject<TextureId>>,
    usage: TextureUsages,
}

struct InFlightSubmission {
    device_id: DeviceId,
    submission_index: wgpu_core::SubmissionIndex,
    slot: Arc<SwapchainSlot>,
}

#[derive(Default)]
struct SwapchainState {
    generation: u64,
    config: Option<SwapchainConfig>,
    pool: BufferPool,
    current: Option<AcquiredFrame>,
    in_flight: VecDeque<InFlightSubmission>,
}

impl SwapchainState {
    fn reap_completed(&mut self) {
        while self
            .in_flight
            .front()
            .is_some_and(|s| !s.slot.is_gpu_busy())
        {
            self.in_flight.pop_front();
        }
    }

    fn track_in_flight(
        &mut self,
        device_id: DeviceId,
        submission_index: Option<wgpu_core::SubmissionIndex>,
        slot: &Arc<SwapchainSlot>,
    ) {
        if let Some(idx) = submission_index
            && idx != 0
            && slot.is_gpu_busy()
        {
            self.in_flight.push_back(InFlightSubmission {
                device_id,
                submission_index: idx,
                slot: Arc::clone(slot),
            });
        }
    }
}

/// GPU swapchain target backed by a Waft [`CompositionLayer`] and [`HardwareBufferAllocator`].
pub struct CompositionSurfaceTarget {
    gpu: Arc<Gpu>,
    allocator: Arc<dyn HardwareBufferAllocator>,
    presenter: FramePresenter,
    occluded: AtomicBool,
    state: Mutex<SwapchainState>,
}

impl CompositionSurfaceTarget {
    pub fn new(
        gpu: Arc<Gpu>,
        layer: Arc<dyn CompositionLayer>,
        allocator: Arc<dyn HardwareBufferAllocator>,
    ) -> Self {
        let presenter = FramePresenter::new(Arc::clone(&gpu), layer);
        Self {
            gpu,
            allocator,
            presenter,
            occluded: AtomicBool::new(false),
            state: Mutex::new(SwapchainState::default()),
        }
    }

    /// Updates whether the owning view is currently occluded or suspended.
    pub fn set_occluded(&self, occluded: bool) {
        self.occluded.store(occluded, Ordering::Release);
    }

    /// Submits pending writes and hands the acquired hardware buffer to the OS compositor.
    pub fn present(&self) {
        let Some((frame, cfg)) = self.take_current_for_present() else {
            return;
        };
        let slot = Arc::clone(&frame.slot);
        let Some(sub_idx) = self.submit_for_present(frame, &cfg) else {
            slot.release_acquired();
            return;
        };
        slot.mark_compositor_held();
        slot.release_acquired();
        self.lock_state()
            .track_in_flight(cfg.device_id, sub_idx, &slot);
        self.presenter
            .present(slot, cfg.device_id, sub_idx, cfg.max_frame_latency);
    }

    fn lock_state(&self) -> MutexGuard<'_, SwapchainState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn take_current_for_present(&self) -> Option<(AcquiredFrame, SwapchainConfig)> {
        let mut state = self.lock_state();
        let frame = state.current.take()?;
        let Some(cfg) = state.config.clone() else {
            frame.slot.release_acquired();
            return None;
        };
        Some((frame, cfg))
    }

    /// Flushes OS handover release, drops the transient wgpu texture handle, installs the
    /// GPU-completion callback, and schedules work on Apple. Returns `None` if GPU is suspended.
    fn submit_for_present(
        &self,
        frame: AcquiredFrame,
        cfg: &SwapchainConfig,
    ) -> Option<Option<wgpu_core::SubmissionIndex>> {
        let instance = self.gpu.instance();
        frame.slot.mark_gpu_busy();
        let slot = frame.slot;
        let mut texture = Some(frame.texture);
        let mut release_idx = None;
        let mut done_idx = 0;

        let allowed = self.gpu.while_allowed(&mut || {
            let tex_id = texture
                .as_ref()
                .expect("present closure runs at most once")
                .id();
            release_idx = release_or_flush(instance, cfg, tex_id, frame.usage);
            drop(texture.take());
            let done_slot = Arc::clone(&slot);
            done_idx = instance.queue_on_submitted_work_done(
                cfg.queue_id,
                Box::new(move || done_slot.mark_gpu_done()),
            );
            if !os::present_requires_gpu_completion() {
                os::wait_until_scheduled(instance, cfg.queue_id);
            }
        });
        if !allowed {
            return None;
        }
        Some(if done_idx != 0 {
            Some(done_idx)
        } else {
            release_idx
        })
    }

    /// Safely retires an unpresented frame so its slot cannot be reused while GPU work submitted
    /// by the guest may still reference it.
    fn retire_unpresented(&self, frame: AcquiredFrame, device_id: DeviceId, queue_id: QueueId) {
        let instance = self.gpu.instance();
        frame.slot.mark_gpu_busy();
        let slot = Arc::clone(&frame.slot);
        let mut texture = Some(frame.texture);
        let mut done_idx = 0;

        let allowed = self.gpu.while_allowed(&mut || {
            let _ = instance.queue_submit(queue_id, &[]);
            let done_slot = Arc::clone(&slot);
            done_idx = instance.queue_on_submitted_work_done(
                queue_id,
                Box::new(move || done_slot.mark_gpu_done()),
            );
            drop(texture.take());
        });
        frame.slot.release_acquired();
        if allowed {
            self.lock_state()
                .track_in_flight(device_id, Some(done_idx), &frame.slot);
        }
    }

    fn prepare_acquire(&self) -> Option<SwapchainConfig> {
        let (stale, cfg) = {
            let mut state = self.lock_state();
            let stale = state.current.take();
            (stale, state.config.clone()?)
        };
        if let Some(frame) = stale {
            self.retire_unpresented(frame, cfg.device_id, cfg.queue_id);
        }
        Some(cfg)
    }

    fn wait_for_frame_latency(&self, cfg: &SwapchainConfig) -> bool {
        let instance = self.gpu.instance();
        let polled = self.gpu.while_allowed(&mut || {
            let _ = instance.device_poll(cfg.device_id, PollType::Poll);
        });
        if !polled {
            return false;
        }
        loop {
            let over_limit = {
                let mut state = self.lock_state();
                state.reap_completed();
                state.in_flight.len() >= cfg.max_frame_latency
            };
            if !over_limit {
                return true;
            }
            if !self.wait_for_oldest_submission(cfg.device_id) {
                return false;
            }
        }
    }

    fn acquire_slot_with_backpressure(
        &self,
        cfg: &SwapchainConfig,
    ) -> Result<Option<(u64, AcquireGuard)>, String> {
        if let Some(pair) = self.try_acquire_slot(cfg)? {
            return Ok(Some(pair));
        }
        if !self.wait_for_oldest_submission(cfg.device_id) {
            return Ok(None);
        }
        self.try_acquire_slot(cfg)
    }

    fn try_acquire_slot(
        &self,
        cfg: &SwapchainConfig,
    ) -> Result<Option<(u64, AcquireGuard)>, String> {
        let mut state = self.lock_state();
        let slot = state.pool.acquire(
            &*self.allocator,
            cfg.width,
            cfg.height,
            cfg.pool_cap,
            os::is_hardware_buffer_busy,
        )?;
        Ok(slot.map(|s| (state.generation, AcquireGuard::new(s))))
    }

    fn import_and_commit(
        &self,
        cfg: &SwapchainConfig,
        generation: u64,
        guard: AcquireGuard,
    ) -> Result<Result<SurfaceFrame, SurfaceError>, String> {
        let instance = self.gpu.instance();
        let spec = cfg.texture_spec();
        let texture_id = match os::import_hardware_buffer_texture(
            instance,
            cfg.device_id,
            guard.slot().buffer(),
            &spec,
        ) {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!("failed to import hardware buffer as wgpu texture: {err}");
                return Ok(Err(SurfaceError::Invalid));
            }
        };
        let texture = Arc::new(GpuObject::new(texture_id, instance));
        let mut acquire_res = Ok(());
        let allowed = self.gpu.while_allowed(&mut || {
            acquire_res = os::acquire_surface_texture(
                instance,
                cfg.device_id,
                cfg.queue_id,
                texture_id,
                cfg.usage,
            );
        });
        if !allowed {
            return Ok(Ok(empty_frame(SurfaceStatus::Timeout)));
        }
        if let Err(err) = acquire_res {
            tracing::warn!("surface texture handover acquire failed: {err}");
            return Ok(Err(SurfaceError::Invalid));
        }

        let mut state = self.lock_state();
        if state.generation != generation {
            return Ok(Ok(empty_frame(SurfaceStatus::Outdated)));
        }
        state.current = Some(AcquiredFrame {
            slot: guard.disarm(),
            texture: Arc::clone(&texture),
            usage: cfg.usage,
        });
        Ok(Ok(SurfaceFrame {
            status: SurfaceStatus::Good,
            texture: Some(texture),
        }))
    }

    fn wait_for_oldest_submission(&self, device_id: DeviceId) -> bool {
        let target = {
            let mut state = self.lock_state();
            state.reap_completed();
            state
                .in_flight
                .front()
                .map(|s| (s.device_id, s.submission_index, Arc::clone(&s.slot)))
        };
        let Some((sub_device, sub_idx, slot)) = target else {
            return true;
        };
        let instance = self.gpu.instance();
        let mut poll_res: Result<PollStatus, _> = Ok(PollStatus::QueueEmpty);
        let allowed = self.gpu.while_allowed(&mut || {
            poll_res = instance.device_poll(
                sub_device,
                PollType::Wait {
                    submission_index: Some(sub_idx),
                    timeout: Some(ACQUIRE_WAIT_TIMEOUT),
                },
            );
            if sub_device != device_id {
                let _ = instance.device_poll(device_id, PollType::Poll);
            }
        });
        if !allowed {
            return false;
        }
        match poll_res {
            Ok(PollStatus::QueueEmpty | PollStatus::WaitSucceeded) => {
                slot.mark_gpu_done();
                self.lock_state().reap_completed();
                true
            }
            Ok(PollStatus::Poll) => false,
            Err(err) => {
                tracing::warn!("surface acquire GPU wait failed: {err}");
                false
            }
        }
    }
}

fn release_or_flush(
    instance: &Global,
    cfg: &SwapchainConfig,
    texture_id: TextureId,
    usage: TextureUsages,
) -> Option<wgpu_core::SubmissionIndex> {
    match os::release_surface_texture(instance, cfg.device_id, cfg.queue_id, texture_id, usage) {
        Ok(Some(idx)) => Some(idx),
        Ok(None) => instance.queue_submit(cfg.queue_id, &[]).ok(),
        Err(err) => {
            tracing::warn!("surface texture handover release failed: {err}");
            instance.queue_submit(cfg.queue_id, &[]).ok()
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
        device_id: DeviceId,
        queue_id: QueueId,
        configuration: &SurfaceConfiguration<Vec<TextureFormat>>,
    ) -> Result<Result<(), ConfigureSurfaceError>, String> {
        if configuration.width == 0 || configuration.height == 0 {
            return Ok(Err(ConfigureSurfaceError::ZeroArea));
        }
        let next = SwapchainConfig::from_surface_config(device_id, queue_id, configuration);
        let retired = {
            let mut state = self.lock_state();
            let prev_device = state.config.as_ref().map(|c| (c.device_id, c.queue_id));
            let prev_frame = state.current.take();
            if !state
                .config
                .as_ref()
                .is_some_and(|prev| prev.matches_layout(&next))
            {
                state.generation = state.generation.wrapping_add(1);
                state.pool.clear();
                state.in_flight.clear();
            }
            state.config = Some(next);
            prev_frame.zip(prev_device)
        };
        if let Some((frame, (prev_dev, prev_q))) = retired {
            self.retire_unpresented(frame, prev_dev, prev_q);
        }
        Ok(Ok(()))
    }

    fn current_texture(&self) -> Result<Result<SurfaceFrame, SurfaceError>, String> {
        if self.occluded.load(Ordering::Acquire) {
            return Ok(Ok(empty_frame(SurfaceStatus::Occluded)));
        }
        if self.gpu.is_suspended() {
            return Ok(Ok(empty_frame(SurfaceStatus::Timeout)));
        }
        let Some(cfg) = self.prepare_acquire() else {
            return Ok(Err(SurfaceError::Invalid));
        };
        if !self.wait_for_frame_latency(&cfg) {
            return Ok(Ok(empty_frame(SurfaceStatus::Timeout)));
        }
        let Some((generation, guard)) = self.acquire_slot_with_backpressure(&cfg)? else {
            return Ok(Ok(empty_frame(SurfaceStatus::Timeout)));
        };
        self.import_and_commit(&cfg, generation, guard)
    }

    fn discard(&self) -> Result<(), String> {
        let retired = {
            let mut state = self.lock_state();
            let frame = state.current.take();
            let dev = state.config.as_ref().map(|c| (c.device_id, c.queue_id));
            frame.zip(dev)
        };
        if let Some((frame, (device_id, queue_id))) = retired {
            self.retire_unpresented(frame, device_id, queue_id);
        }
        Ok(())
    }

    fn hdr_info(&self, _instance: &Global, _adapter: AdapterId) -> DisplayHdrInfo {
        DisplayHdrInfo::default()
    }
}
