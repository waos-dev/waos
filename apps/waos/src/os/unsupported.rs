//! Fallback OS module for targets whose hardware-buffer GPU import is not yet wired.

use std::sync::Arc;

use waft_embedder::{HardwareBuffer, HardwareBufferFormat, PlatformRef};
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

pub(super) fn is_hardware_buffer_busy(_buffer: &Arc<dyn HardwareBuffer>) -> bool {
    false
}

pub(super) fn prune_stale_restorable_tasks(_platform: &PlatformRef) {}

pub(super) fn import_hardware_buffer_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _buffer: &Arc<dyn HardwareBuffer>,
    _spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    Err("hardware-buffer GPU texture import is not yet implemented on this OS".to_owned())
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
