//! Apple (macOS / iOS) OS integration: zero-copy `IOSurface` <-> Metal `wgpu-core` texture import.

// Wrapping an `IOSurface` in a Metal texture and importing it into `wgpu-core` requires `unsafe`.
#![allow(unsafe_code)]

use std::sync::Arc;

use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};
use waft_embedder::{HardwareBuffer, HardwareBufferFormat, PlatformRef};
use waft_embedder_apple::hardware_buffers::SurfaceBuffer;
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, QueueId, TextureId};
use wgpu_types::{TextureFormat, TextureUsages};

use super::SurfaceTextureSpec;

const SURFACE_FORMATS: &[TextureFormat] =
    &[TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb];

pub(super) fn init_logging() {}

pub(super) fn surface_hardware_buffer_format() -> HardwareBufferFormat {
    HardwareBufferFormat::Bgra8
}

pub(super) fn surface_texture_formats() -> &'static [TextureFormat] {
    SURFACE_FORMATS
}

pub(super) fn gpu_device_opener() -> Option<Arc<dyn DeviceOpener>> {
    None
}

pub(super) fn acquire_surface_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _queue_id: QueueId,
    _texture_id: TextureId,
    _usage: TextureUsages,
) -> Result<(), String> {
    Ok(())
}

pub(super) fn release_surface_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _queue_id: QueueId,
    _texture_id: TextureId,
    _usage: TextureUsages,
) -> Result<Option<wgpu_core::SubmissionIndex>, String> {
    Ok(None)
}

pub(super) fn is_hardware_buffer_busy(buffer: &Arc<dyn HardwareBuffer>) -> bool {
    let any: &dyn std::any::Any = &**buffer;
    any.downcast_ref::<SurfaceBuffer>()
        .is_some_and(|sb| sb.surface().is_in_use())
}

pub(super) fn prune_stale_restorable_tasks(_platform: &PlatformRef) {}

pub(super) fn import_hardware_buffer_texture(
    gpu: &Global,
    device_id: DeviceId,
    buffer: &Arc<dyn HardwareBuffer>,
    spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    let any: &dyn std::any::Any = &**buffer;
    let sb = any
        .downcast_ref::<SurfaceBuffer>()
        .ok_or_else(|| "hardware buffer is not an Apple SurfaceBuffer".to_owned())?;

    let metal_format = match spec.format {
        TextureFormat::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        TextureFormat::Bgra8UnormSrgb => MTLPixelFormat::BGRA8Unorm_sRGB,
        other => return Err(format!("unsupported Apple surface format: {other:?}")),
    };

    let desc = build_metal_descriptor(spec, metal_format);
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

    let hal_texture = unsafe {
        wgpu_hal::metal::Device::texture_from_raw(
            metal_texture,
            spec.format,
            MTLTextureType::Type2D,
            1,
            1,
            wgpu_hal::CopyExtent {
                width: spec.width,
                height: spec.height,
                depth: 1,
            },
            Some(release),
        )
    };

    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(std::borrow::Cow::Borrowed("waos-composition-surface")),
        size: wgpu_types::Extent3d {
            width: spec.width,
            height: spec.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu_types::TextureDimension::D2,
        format: spec.format,
        usage: spec.usage,
        view_formats: spec.view_formats.to_vec(),
    };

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

fn build_metal_descriptor(
    spec: &SurfaceTextureSpec<'_>,
    metal_format: MTLPixelFormat,
) -> objc2::rc::Retained<MTLTextureDescriptor> {
    let mut metal_usage = MTLTextureUsage::empty();
    if spec.usage.contains(TextureUsages::RENDER_ATTACHMENT) {
        metal_usage |= MTLTextureUsage::RenderTarget;
    }
    if spec.usage.contains(TextureUsages::TEXTURE_BINDING) {
        metal_usage |= MTLTextureUsage::ShaderRead;
    }
    if spec.usage.contains(TextureUsages::STORAGE_BINDING) {
        metal_usage |= MTLTextureUsage::ShaderWrite;
    }
    if !spec.view_formats.is_empty() {
        metal_usage |= MTLTextureUsage::PixelFormatView;
    }

    let desc = MTLTextureDescriptor::new();
    desc.setTextureType(MTLTextureType::Type2D);
    desc.setPixelFormat(metal_format);
    unsafe {
        desc.setWidth(spec.width as usize);
        desc.setHeight(spec.height as usize);
    }
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(metal_usage);
    desc
}
