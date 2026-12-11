//! Fallback OS module for targets whose hardware-buffer GPU import is not yet wired.

use std::sync::Arc;

use waft_embedder::HardwareBuffer;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, TextureId};

use super::SurfaceTextureSpec;

pub(super) fn is_hardware_buffer_busy(_buffer: &Arc<dyn HardwareBuffer>) -> bool {
    false
}

pub(super) fn import_hardware_buffer_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _buffer: &Arc<dyn HardwareBuffer>,
    _spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    Err("hardware-buffer GPU texture import is not yet implemented on this OS".to_owned())
}
