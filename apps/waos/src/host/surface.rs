//! `SurfaceTarget` backed directly by a `wgpu_core` surface created from a `RawWindowHandle`.

use std::sync::Arc;

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use waos_bridge_waos_gpu::{Device, GpuObject, SurfaceFrame, SurfaceTarget};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, SurfaceId};
use wgpu_core::present::{ConfigureSurfaceError, SurfaceError};

/// Live GPU swapchain surface bound to a desktop window's native handle.
pub struct WaftSurfaceTarget {
    instance: Arc<Global>,
    surface_id: SurfaceId,
}

impl WaftSurfaceTarget {
    /// Creates a `wgpu_core` surface for `window_handle` on `instance`.
    ///
    /// Returns `None` on platforms where a raw display handle cannot be constructed without
    /// additional display-server context.
    pub fn from_raw_window(
        instance: Arc<Global>,
        window_handle: RawWindowHandle,
    ) -> Result<Self, String> {
        let display_handle = default_display_handle()
            .ok_or_else(|| "unsupported display handle for direct GPU surface".to_owned())?;

        #[allow(unsafe_code)]
        let surface_id = unsafe {
            instance
                .instance_create_surface(Some(display_handle), window_handle, None)
                .map_err(|e| format!("failed to create wgpu surface: {e}"))?
        };

        Ok(Self {
            instance,
            surface_id,
        })
    }

    /// Presents the texture most recently acquired from this surface.
    pub fn present(&self) {
        if let Err(err) = self.instance.surface_present(self.surface_id) {
            tracing::debug!("surface_present failed: {err}");
        }
    }
}

impl Drop for WaftSurfaceTarget {
    fn drop(&mut self) {
        self.instance.surface_drop(self.surface_id);
    }
}

impl SurfaceTarget for WaftSurfaceTarget {
    fn capabilities(
        &self,
        instance: &Global,
        adapter: AdapterId,
    ) -> wgpu_types::SurfaceCapabilities {
        instance
            .surface_get_capabilities(self.surface_id, adapter)
            .unwrap_or_default()
    }

    fn configure(
        &self,
        device: &Device,
        configuration: &wgpu_types::SurfaceConfiguration<Vec<wgpu_types::TextureFormat>>,
    ) -> wasmtime::Result<Result<(), ConfigureSurfaceError>> {
        match self
            .instance
            .surface_configure(self.surface_id, device.device_id(), configuration)
        {
            None => Ok(Ok(())),
            Some(err) => Ok(Err(err)),
        }
    }

    fn current_texture(&self) -> wasmtime::Result<Result<SurfaceFrame, SurfaceError>> {
        match self
            .instance
            .surface_get_current_texture(self.surface_id, None)
        {
            Ok(output) => Ok(Ok(SurfaceFrame {
                status: output.status,
                texture: output
                    .texture
                    .map(|id| Arc::new(GpuObject::new(id, &self.instance))),
            })),
            Err(err) => Ok(Err(err)),
        }
    }

    fn discard(&self) -> wasmtime::Result<()> {
        let _ = self.instance.surface_texture_discard(self.surface_id);
        Ok(())
    }

    fn hdr_info(&self, _instance: &Global, _adapter: AdapterId) -> wgpu_types::DisplayHdrInfo {
        wgpu_types::DisplayHdrInfo::default()
    }
}

fn default_display_handle() -> Option<RawDisplayHandle> {
    #[cfg(target_os = "macos")]
    {
        Some(RawDisplayHandle::AppKit(
            raw_window_handle::AppKitDisplayHandle::new(),
        ))
    }
    #[cfg(target_os = "windows")]
    {
        Some(RawDisplayHandle::Windows(
            raw_window_handle::WindowsDisplayHandle::new(),
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}
