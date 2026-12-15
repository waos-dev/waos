//! Runner-agnostic GPU presentation surface target (`SurfaceTarget`, `SurfaceFrame`).
//!
//! Host shells implement [`SurfaceTarget`] over platform hardware buffers / composition layers
//! without depending on `wasmtime` or any WIT bridge.

use std::sync::Arc;

use waos_kernel::Object;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::present::{ConfigureSurfaceError, SurfaceError};

use crate::GpuObject;

/// Host presentation target handed to a guest view via [`surface_target_object`].
///
/// The outer `Result<_, String>` signals a fatal host/embedder failure; the inner `Result`
/// reports WebGPU surface validation or acquisition errors back to the guest's device error sink.
pub trait SurfaceTarget: Send + Sync {
    /// Supported formats, usages, and alpha modes on `adapter` of `instance`.
    fn capabilities(
        &self,
        instance: &Global,
        adapter: AdapterId,
    ) -> wgpu_types::SurfaceCapabilities;

    /// Configures this target to hand out frames drawn on `device` and `queue`, retaining
    /// references while frames are in flight.
    fn configure(
        &self,
        device: &Arc<GpuObject<DeviceId>>,
        queue: &Arc<GpuObject<QueueId>>,
        configuration: &wgpu_types::SurfaceConfiguration<Vec<wgpu_types::TextureFormat>>,
    ) -> Result<Result<(), ConfigureSurfaceError>, String>;

    /// Acquires the next drawable frame texture for the configured swapchain.
    fn current_texture(&self) -> Result<Result<SurfaceFrame, SurfaceError>, String>;

    /// Releases the currently acquired frame without presenting it.
    fn discard(&self) -> Result<(), String>;

    /// Display HDR range metadata for this surface on `adapter`.
    fn hdr_info(&self, instance: &Global, adapter: AdapterId) -> wgpu_types::DisplayHdrInfo;
}

/// One acquired swapchain frame returned by [`SurfaceTarget::current_texture`].
pub struct SurfaceFrame {
    pub status: wgpu_types::SurfaceStatus,
    pub texture: Option<Arc<GpuObject<TextureId>>>,
}

/// Packs a [`SurfaceTarget`] into a kernel [`Object`] suitable for `View::surface_target()` and
/// `waos:gpu/surface-handles.from-handle`.
pub fn surface_target_object(target: Arc<dyn SurfaceTarget>) -> Object {
    Object::from(target)
}
