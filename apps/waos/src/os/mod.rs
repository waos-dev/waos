//! OS-specific platform integration isolated behind one `#[cfg]` dispatch point.
//!
//! All `unsafe` GPU/OS interop lives inside the active platform module (`apple` on macOS/iOS,
//! `android` on Android, future `linux` / `windows` modules beside them), keeping `host/` and
//! `state/` 100% platform-agnostic and `unsafe`-free.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
mod unsupported;

#[cfg(target_os = "android")]
use android as current;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use apple as current;
#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
use unsupported as current;

use std::sync::Arc;

use waft_embedder::{HardwareBuffer, HardwareBufferFormat, PlatformRef};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, QueueId, TextureId};
use wgpu_types::{TextureFormat, TextureUsages};

/// Parameters describing the `wgpu-core` texture to import over a [`HardwareBuffer`].
pub struct SurfaceTextureSpec<'a> {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub usage: TextureUsages,
    pub view_formats: &'a [TextureFormat],
}

/// Initializes OS-native logging (for example Android `logcat`).
pub fn init_logging() {
    current::init_logging();
}

/// Hardware buffer pixel format allocated for guest swapchains on this OS.
pub fn surface_hardware_buffer_format() -> HardwareBufferFormat {
    current::surface_hardware_buffer_format()
}

/// Supported `wgpu` surface texture formats on this OS.
pub fn surface_texture_formats() -> &'static [TextureFormat] {
    current::surface_texture_formats()
}

/// Optional platform [`DeviceOpener`] adding OS-specific backend extensions to guest GPU devices.
pub fn gpu_device_opener() -> Option<Arc<dyn DeviceOpener>> {
    current::gpu_device_opener()
}

/// Removes stale non-primary task cards left over from an earlier process run (Android Recents).
pub fn prune_stale_restorable_tasks(platform: &PlatformRef) {
    current::prune_stale_restorable_tasks(platform);
}

/// Reports whether the OS compositor is still actively reading `buffer`.
pub fn is_hardware_buffer_busy(buffer: &Arc<dyn HardwareBuffer>) -> bool {
    current::is_hardware_buffer_busy(buffer)
}

/// Imports `buffer` onto `device_id` as a zero-copy `wgpu-core` texture whose drop callback holds
/// `buffer` alive until the GPU finishes with it.
pub fn import_hardware_buffer_texture(
    gpu: &Global,
    device_id: DeviceId,
    buffer: &Arc<dyn HardwareBuffer>,
    spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    current::import_hardware_buffer_texture(gpu, device_id, buffer, spec)
}

/// Acquires queue ownership of a newly imported surface texture before guest rendering begins.
pub fn acquire_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    usage: TextureUsages,
) -> Result<(), String> {
    current::acquire_surface_texture(gpu, device_id, queue_id, texture_id, usage)
}

/// Releases queue ownership of a rendered surface texture to the OS compositor prior to `present`.
pub fn release_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    usage: TextureUsages,
) -> Result<Option<wgpu_core::SubmissionIndex>, String> {
    current::release_surface_texture(gpu, device_id, queue_id, texture_id, usage)
}
