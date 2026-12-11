//! OS-specific platform integration isolated behind one `#[cfg]` dispatch point.
//!
//! All `unsafe` GPU/OS interop lives inside the active platform module (`apple` on macOS/iOS,
//! future `linux` / `windows` / `android` modules beside it), keeping `host/` and `state/` 100%
//! platform-agnostic and `unsafe`-free.

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod unsupported;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use apple as current;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
use unsupported as current;

use std::sync::Arc;

use waft_embedder::HardwareBuffer;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, TextureId};
use wgpu_types::{TextureFormat, TextureUsages};

/// Parameters describing the `wgpu-core` texture to import over a [`HardwareBuffer`].
pub struct SurfaceTextureSpec<'a> {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub usage: TextureUsages,
    pub view_formats: &'a [TextureFormat],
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
