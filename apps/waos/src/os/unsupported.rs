//! Fallback OS module for targets whose hardware-buffer GPU import is not yet wired.

use std::path::Path;
use std::sync::Arc;

use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef};
use waos_cap_files::{ExternalTarget, StoredMount};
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

pub(super) fn hardware_buffer_allocator(
    platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    platform
        .gpu(None)
        .and_then(|gpu| gpu.hardware_buffer_allocator())
}

pub(super) fn attach_persistent_mount(
    target: ExternalTarget,
    _path: &Path,
    _is_directory: bool,
) -> ExternalTarget {
    target
}

pub(super) fn reopen_persistent_mount(stored: &StoredMount) -> Result<ExternalTarget, String> {
    Err(format!(
        "opaque persistent mount `{}` is not supported on this OS",
        stored.id
    ))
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

pub(super) fn surface_pool_capacity(max_frame_latency: usize) -> usize {
    max_frame_latency + 1
}

pub(super) fn present_requires_gpu_completion() -> bool {
    true
}

pub(super) fn wait_until_scheduled(_gpu: &Global, _queue_id: QueueId) {}

pub(super) fn activate_application() {}

pub(super) struct ActivityGuard;

pub(super) fn begin_user_activity(_reason: &str) -> Option<ActivityGuard> {
    None
}
