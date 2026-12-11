//! Zero-copy `SurfaceTarget` presenting guest `wgpu-core` frames onto a Waft `CompositionLayer`
//! via platform `HardwareBuffer`s (`IOSurface` on Apple platforms).
//!
//! Because guest pixels land on a `CompositionLayer` instead of hijacking a window's raw handle,
//! guest views render as regular `CompositionLayerView` widgets inside `waft::Shell` — enabling
//! both independent native windows (Coherence) and composed shell layouts / overlaid prompts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use waft_embedder::{
    CompositionLayer, HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat,
    HardwareBufferUsage,
};
use waos_bridge_waos_gpu::{Device, GpuObject, SurfaceFrame, SurfaceTarget};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::present::{ConfigureSurfaceError, SurfaceError};
use wgpu_types::{
    CompositeAlphaMode, DisplayHdrInfo, PollType, PresentMode, SurfaceCapabilities,
    SurfaceConfiguration, SurfaceStatus, TextureFormat, TextureUsages,
};

const MAX_POOL_BUFFERS: usize = 6;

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
    in_use: Arc<AtomicBool>,
}

#[derive(Default)]
struct SwapchainState {
    config: Option<ConfiguredSwapchain>,
    pool: Vec<PoolSlot>,
    current: Option<AcquiredFrame>,
}

/// GPU swapchain target backed by a Waft [`CompositionLayer`] and [`HardwareBufferAllocator`].
pub struct CompositionSurfaceTarget {
    instance: Arc<Global>,
    layer: Arc<dyn CompositionLayer>,
    allocator: Arc<dyn HardwareBufferAllocator>,
    state: Mutex<SwapchainState>,
}

impl CompositionSurfaceTarget {
    pub fn new(
        instance: Arc<Global>,
        layer: Arc<dyn CompositionLayer>,
        allocator: Arc<dyn HardwareBufferAllocator>,
    ) -> Self {
        Self {
            instance,
            layer,
            allocator,
            state: Mutex::new(SwapchainState::default()),
        }
    }

    /// Submits pending writes, waits for GPU completion, and presents the acquired hardware buffer
    /// onto this target's [`CompositionLayer`].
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

        let submission_index = self.instance.queue_submit(queue_id, &[]).ok();
        let _ = self.instance.device_poll(
            device_id,
            PollType::Wait {
                submission_index,
                timeout: Some(Duration::from_secs(2)),
            },
        );

        let release_flag = frame.in_use;
        self.layer.present(
            frame.buffer,
            Vec::new(),
            Box::new(move || release_flag.store(false, Ordering::Release)),
        );
    }
}

impl SurfaceTarget for CompositionSurfaceTarget {
    fn capabilities(&self, _instance: &Global, _adapter: AdapterId) -> SurfaceCapabilities {
        SurfaceCapabilities {
            formats: vec![TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb],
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
        device: &Device,
        configuration: &SurfaceConfiguration<Vec<TextureFormat>>,
    ) -> wasmtime::Result<Result<(), ConfigureSurfaceError>> {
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
            device_id: device.device_id(),
            queue_id: device.queue_id(),
            width: configuration.width,
            height: configuration.height,
            format: configuration.format,
            usage: configuration.usage,
            view_formats: configuration.view_formats.clone(),
        });
        Ok(Ok(()))
    }

    fn current_texture(&self) -> wasmtime::Result<Result<SurfaceFrame, SurfaceError>> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = state.current.take() {
            prev.in_use.store(false, Ordering::Release);
        }
        let Some(cfg) = &state.config else {
            return Ok(Err(SurfaceError::Invalid));
        };

        let (width, height, device_id, format, usage, view_formats) = (
            cfg.width,
            cfg.height,
            cfg.device_id,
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

        let texture_id = match import_buffer_texture(
            &self.instance,
            device_id,
            &buffer,
            width,
            height,
            format,
            usage,
            &view_formats,
        ) {
            Ok(id) => id,
            Err(err) => {
                in_use.store(false, Ordering::Release);
                tracing::warn!("failed to import hardware buffer as wgpu texture: {err}");
                return Ok(Err(SurfaceError::Invalid));
            }
        };

        state.current = Some(AcquiredFrame { buffer, in_use });
        Ok(Ok(SurfaceFrame {
            status: SurfaceStatus::Good,
            texture: Some(Arc::new(GpuObject::new(texture_id, &self.instance))),
        }))
    }

    fn discard(&self) -> wasmtime::Result<()> {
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
        .find(|s| !s.in_use.load(Ordering::Acquire) && !is_buffer_busy(&s.buffer))
    {
        slot.in_use.store(true, Ordering::Release);
        return Ok((slot.buffer.clone(), slot.in_use.clone()));
    }

    let buffer = allocator
        .allocate(
            width,
            height,
            HardwareBufferFormat::Bgra8,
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

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn is_buffer_busy(buffer: &Arc<dyn HardwareBuffer>) -> bool {
    let any: &dyn std::any::Any = &**buffer;
    any.downcast_ref::<waft_embedder_apple::hardware_buffers::SurfaceBuffer>()
        .is_some_and(|sb| sb.surface().is_in_use())
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn is_buffer_busy(_buffer: &Arc<dyn HardwareBuffer>) -> bool {
    false
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(clippy::too_many_arguments)]
fn import_buffer_texture(
    gpu: &Global,
    device_id: DeviceId,
    buffer: &Arc<dyn HardwareBuffer>,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsages,
    view_formats: &[TextureFormat],
) -> Result<TextureId, String> {
    use objc2_metal::{
        MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
        MTLTextureUsage,
    };
    use waft_embedder_apple::hardware_buffers::SurfaceBuffer;

    let any: &dyn std::any::Any = &**buffer;
    let sb = any
        .downcast_ref::<SurfaceBuffer>()
        .ok_or_else(|| "hardware buffer is not an Apple SurfaceBuffer".to_owned())?;

    let metal_format = match format {
        TextureFormat::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        TextureFormat::Bgra8UnormSrgb => MTLPixelFormat::BGRA8Unorm_sRGB,
        other => return Err(format!("unsupported Apple surface format: {other:?}")),
    };

    let mut metal_usage = MTLTextureUsage::empty();
    if usage.contains(TextureUsages::RENDER_ATTACHMENT) {
        metal_usage |= MTLTextureUsage::RenderTarget;
    }
    if usage.contains(TextureUsages::TEXTURE_BINDING) {
        metal_usage |= MTLTextureUsage::ShaderRead;
    }
    if usage.contains(TextureUsages::STORAGE_BINDING) {
        metal_usage |= MTLTextureUsage::ShaderWrite;
    }
    if !view_formats.is_empty() {
        metal_usage |= MTLTextureUsage::PixelFormatView;
    }

    let desc = MTLTextureDescriptor::new();
    desc.setTextureType(MTLTextureType::Type2D);
    desc.setPixelFormat(metal_format);
    #[allow(unsafe_code)]
    unsafe {
        desc.setWidth(width as usize);
        desc.setHeight(height as usize);
    }
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(metal_usage);

    #[allow(unsafe_code)]
    let metal_texture = {
        let hal = unsafe { gpu.device_as_hal::<wgpu_core::api::Metal>(device_id) }
            .ok_or_else(|| "wgpu device is not backed by Metal".to_owned())?;
        hal.raw_device()
            .newTextureWithDescriptor_iosurface_plane(&desc, sb.surface(), 0)
            .ok_or_else(|| "Metal failed to wrap IOSurface in a texture".to_owned())?
    };

    // Hold the `HardwareBuffer` until `wgpu-core` finishes with the texture.
    let held_buffer = buffer.clone();
    let release: wgpu_hal::DropCallback = Box::new(move || drop(held_buffer));

    #[allow(unsafe_code)]
    let hal_texture = unsafe {
        wgpu_hal::metal::Device::texture_from_raw(
            metal_texture,
            format,
            MTLTextureType::Type2D,
            1,
            1,
            wgpu_hal::CopyExtent {
                width,
                height,
                depth: 1,
            },
            Some(release),
        )
    };

    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(std::borrow::Cow::Borrowed("waos-composition-surface")),
        size: wgpu_types::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu_types::TextureDimension::D2,
        format,
        usage,
        view_formats: view_formats.to_vec(),
    };

    #[allow(unsafe_code)]
    let (texture_id, err) = unsafe {
        gpu.create_texture_from_hal(
            Box::new(hal_texture),
            device_id,
            &descriptor,
            wgpu_types::TextureUses::UNINITIALIZED,
            None,
        )
    };
    if let Some(err) = err {
        return Err(format!("create_texture_from_hal failed: {err:?}"));
    }
    Ok(texture_id)
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
#[allow(clippy::too_many_arguments)]
fn import_buffer_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _buffer: &Arc<dyn HardwareBuffer>,
    _width: u32,
    _height: u32,
    _format: TextureFormat,
    _usage: TextureUsages,
    _view_formats: &[TextureFormat],
) -> Result<TextureId, String> {
    Err(
        "CompositionSurfaceTarget hardware-buffer import is not yet implemented on this OS"
            .to_owned(),
    )
}
