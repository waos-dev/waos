//! Fallback OS module for targets whose hardware-buffer GPU import is not yet wired.

use std::path::Path;
use std::sync::Arc;

use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef};
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, QueueId, TextureId};
use wgpu_types::{TextureFormat, TextureUsages};

use super::{SurfaceRelease, SurfaceTextureSpec};

const SURFACE_FORMATS: &[TextureFormat] =
    &[TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb];

pub(super) const GPU_BACKENDS: wgpu_types::Backends = wgpu_types::Backends::PRIMARY;

pub(super) fn adapter_gpu(
    _instance: &Global,
    _adapter: wgpu_core::id::AdapterId,
) -> Option<waft_embedder::GpuId> {
    None
}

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

pub(super) fn shared_memory_allocator(
    _platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    None
}

pub(super) fn device_imports_gpu_memory(_gpu: &Global, _device_id: DeviceId) -> bool {
    true
}

pub(super) fn has_pending_reads(_buffer: &dyn HardwareBuffer) -> bool {
    false
}

/// No frame is read back on this OS: the compositor imports every buffer.
pub(super) enum Readback {}

pub(super) fn finish_readback(readback: Readback) -> Result<(), String> {
    match readback {}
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
    _buffer: &Arc<dyn HardwareBuffer>,
    _usage: TextureUsages,
) -> Result<(), String> {
    Ok(())
}

pub(super) fn release_surface_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _queue_id: QueueId,
    _texture_id: TextureId,
    _buffer: &Arc<dyn HardwareBuffer>,
    _usage: TextureUsages,
) -> Result<SurfaceRelease, String> {
    Ok(SurfaceRelease {
        submission: None,
        readback: None,
    })
}

pub(super) fn autoreleasepool<R>(work: impl FnOnce() -> R) -> R {
    work()
}

pub(super) fn activate_application() {}

pub(super) struct ActivityGuard;

pub(super) fn begin_user_activity(_reason: &str) -> Option<ActivityGuard> {
    None
}
