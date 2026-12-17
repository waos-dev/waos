//! The surface: where a view's frames come from, as wgpu's surface is. The embedder brings the
//! target behind it, the [`SurfaceTarget`], which says what it can be configured with, makes
//! itself ready for a configuration, hands out one texture per frame, and takes one back
//! unpresented; presenting is the view's, which owns the frame's timing and its layers.
//!
//! The invariant: a frame's texture is handed to the program on the device the surface was last
//! configured with, its errors, a frame refused among them, that device's; and a target is
//! configured only as its capabilities allow on that device's adapter, checked here as wgpu-core
//! checks a surface's configuration, so no target checks it again.

use std::sync::{Arc, Mutex, Weak};

use waos_cap_gpu::{GpuObject, SurfaceTarget};
use wasmtime::component::Resource;
use wgpu_core::id::TextureId;
use wgpu_core::present::ConfigureSurfaceError;
use wgpu_types::{TextureUsages, TextureUses};

use crate::GpuCtx;
use crate::adapters::Adapter;
use crate::devices::Device;
use crate::textures::Texture;
use crate::wasdk::gpu::gpu::{
    self, CurrentSurfaceTexture, DisplayHdrInfo, SurfaceCapabilities, SurfaceConfiguration,
};

/// A surface as the program holds it, every handle on one target sharing its configuration.
#[derive(Clone)]
pub struct Surface(Arc<SurfaceState>);

/// A surface as an embedder keeps it to hand out again: weakly, keeping nothing alive.
pub struct WeakSurface(Weak<SurfaceState>);

impl WeakSurface {
    /// The surface, while a handle on it is still held.
    pub fn upgrade(&self) -> Option<Surface> {
        self.0.upgrade().map(Surface)
    }
}

struct SurfaceState {
    target: Arc<dyn SurfaceTarget>,
    configured: Mutex<Option<Configured>>,
}

/// What `configure` last set, and on which device.
#[derive(Clone)]
struct Configured {
    device: Device,
    configuration: wgpu_types::SurfaceConfiguration<Vec<wgpu_types::TextureFormat>>,
}

impl Surface {
    /// A surface over `target`, not configured yet.
    pub fn new(target: Arc<dyn SurfaceTarget>) -> Surface {
        Surface(Arc::new(SurfaceState {
            target,
            configured: Mutex::new(None),
        }))
    }

    /// The surface as an embedder keeps it.
    pub fn downgrade(&self) -> WeakSurface {
        WeakSurface(Arc::downgrade(&self.0))
    }

    pub(crate) fn target(&self) -> Arc<dyn SurfaceTarget> {
        Arc::clone(&self.0.target)
    }

    fn configured(&self) -> Option<Configured> {
        self.0.configured.lock().unwrap().clone()
    }

    /// The texture of `frame` as the program holds it: on the configured device, described by
    /// the configuration.
    fn frame_texture(configured: &Configured, texture: Arc<GpuObject<TextureId>>) -> Texture {
        let configuration = &configured.configuration;
        configured.device.texture(
            texture,
            wgpu_types::TextureDescriptor {
                label: None,
                size: wgpu_types::Extent3d {
                    width: configuration.width,
                    height: configuration.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu_types::TextureDimension::D2,
                format: configuration.format,
                usage: configuration.usage,
                view_formats: configuration.view_formats.clone(),
            },
        )
    }
}

impl gpu::HostSurface for GpuCtx<'_> {
    fn capabilities(
        &mut self,
        surface: Resource<Surface>,
        adapter: Resource<Adapter>,
    ) -> wasmtime::Result<SurfaceCapabilities> {
        let adapter = self.table.get(&adapter)?.id();
        let target = self.table.get(&surface)?.target();
        Ok(target.capabilities(self.instance, adapter).into())
    }

    fn configure(
        &mut self,
        surface: Resource<Surface>,
        device: Resource<Device>,
        configuration: SurfaceConfiguration,
    ) -> wasmtime::Result<()> {
        let device = self.table.get(&device)?.clone();
        let configuration = configuration.into();
        let surface = self.table.get(&surface)?;
        let target = &surface.0.target;
        let capabilities = target.capabilities(self.instance, device.adapter_id());
        let configured = match check_configuration(&configuration, &capabilities) {
            Ok(()) => target
                .configure(device.raw_device(), device.raw_queue(), &configuration)
                .map_err(|err| wasmtime::format_err!("{err}"))?,
            Err(error) => Err(error),
        };
        match configured {
            Ok(()) => {
                *surface.0.configured.lock().unwrap() = Some(Configured {
                    device,
                    configuration,
                });
            }
            Err(error) => device
                .errors
                .report(Some(error), "Surface::configure", None),
        }
        Ok(())
    }

    fn configuration(
        &mut self,
        surface: Resource<Surface>,
    ) -> wasmtime::Result<Option<SurfaceConfiguration>> {
        let configured = self.table.get(&surface)?.configured();
        Ok(configured.map(|configured| (&configured.configuration).into()))
    }

    fn current_texture(
        &mut self,
        surface: Resource<Surface>,
    ) -> wasmtime::Result<CurrentSurfaceTexture> {
        let surface = self.table.get(&surface)?;
        let Some(configured) = surface.configured() else {
            wasmtime::bail!("Surface::get_current_texture before the surface is configured")
        };
        let frame = match surface
            .0
            .target
            .current_texture()
            .map_err(|err| wasmtime::format_err!("{err}"))?
        {
            Ok(frame) => frame,
            Err(refusal) => {
                (configured.device.errors).report(
                    Some(refusal),
                    "Surface::get_current_texture",
                    None,
                );
                return Ok(CurrentSurfaceTexture::Validation);
            }
        };
        let mut texture = || -> wasmtime::Result<Resource<Texture>> {
            let Some(texture) = frame.texture.clone() else {
                wasmtime::bail!(
                    "the surface's target answered {:?} with no texture",
                    frame.status
                )
            };
            Ok(self
                .table
                .push(Surface::frame_texture(&configured, texture))?)
        };
        Ok(match frame.status {
            wgpu_types::SurfaceStatus::Good => CurrentSurfaceTexture::Success(texture()?),
            wgpu_types::SurfaceStatus::Suboptimal => CurrentSurfaceTexture::Suboptimal(texture()?),
            wgpu_types::SurfaceStatus::Timeout => CurrentSurfaceTexture::Timeout,
            wgpu_types::SurfaceStatus::Occluded => CurrentSurfaceTexture::Occluded,
            wgpu_types::SurfaceStatus::Outdated => CurrentSurfaceTexture::Outdated,
            wgpu_types::SurfaceStatus::Lost => CurrentSurfaceTexture::Lost,
            wgpu_types::SurfaceStatus::Validation => CurrentSurfaceTexture::Validation,
        })
    }

    fn discard(&mut self, surface: Resource<Surface>) -> wasmtime::Result<()> {
        self.table
            .get(&surface)?
            .0
            .target
            .discard()
            .map_err(|err| wasmtime::format_err!("{err}"))
    }

    fn hdr_info(
        &mut self,
        surface: Resource<Surface>,
        adapter: Resource<Adapter>,
    ) -> wasmtime::Result<DisplayHdrInfo> {
        let adapter = self.table.get(&adapter)?.id();
        let target = self.table.get(&surface)?.target();
        Ok(target.hdr_info(self.instance, adapter).into())
    }

    fn drop(&mut self, surface: Resource<Surface>) -> wasmtime::Result<()> {
        self.table.delete(surface)?;
        Ok(())
    }
}

/// Whether `configuration` is one a target with `capabilities` takes, as wgpu-core checks a
/// surface's: an area, a format it offers, view formats that change only the format's sRGB-ness,
/// and usages it offers.
fn check_configuration(
    configuration: &wgpu_types::SurfaceConfiguration<Vec<wgpu_types::TextureFormat>>,
    capabilities: &wgpu_types::SurfaceCapabilities,
) -> Result<(), ConfigureSurfaceError> {
    let format = configuration.format;
    if configuration.width == 0 || configuration.height == 0 {
        return Err(ConfigureSurfaceError::ZeroArea);
    }
    if !capabilities.formats.contains(&format) {
        return Err(ConfigureSurfaceError::UnsupportedFormat {
            requested: format,
            available: capabilities.formats.clone(),
        });
    }
    if let Some(&view_format) = configuration
        .view_formats
        .iter()
        .find(|view_format| view_format.remove_srgb_suffix() != format.remove_srgb_suffix())
    {
        return Err(ConfigureSurfaceError::InvalidViewFormat(
            view_format,
            format,
        ));
    }
    if !capabilities.usages.contains(configuration.usage) {
        return Err(ConfigureSurfaceError::UnsupportedUsage {
            requested: texture_uses(configuration.usage),
            available: texture_uses(capabilities.usages),
        });
    }
    Ok(())
}

/// `usages` as wgpu-core's surface errors name them.
fn texture_uses(usages: TextureUsages) -> TextureUses {
    [
        (TextureUsages::COPY_SRC, TextureUses::COPY_SRC),
        (TextureUsages::COPY_DST, TextureUses::COPY_DST),
        (TextureUsages::TEXTURE_BINDING, TextureUses::RESOURCE),
        (
            TextureUsages::STORAGE_BINDING,
            TextureUses::STORAGE_READ_WRITE,
        ),
        (TextureUsages::RENDER_ATTACHMENT, TextureUses::COLOR_TARGET),
    ]
    .into_iter()
    .filter(|(usage, _)| usages.contains(*usage))
    .fold(TextureUses::empty(), |uses, (_, used_as)| uses | used_as)
}

#[cfg(test)]
mod tests {
    use wgpu_types::{SurfaceCapabilities, SurfaceConfiguration, TextureFormat};

    use super::*;

    fn capabilities() -> SurfaceCapabilities {
        SurfaceCapabilities {
            formats: vec![TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb],
            usages: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            ..SurfaceCapabilities::default()
        }
    }

    fn configuration(format: TextureFormat) -> SurfaceConfiguration<Vec<TextureFormat>> {
        SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format,
            width: 64,
            height: 64,
            present_mode: wgpu_types::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu_types::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
            color_space: wgpu_types::SurfaceColorSpace::Auto,
        }
    }

    #[test]
    fn a_format_the_target_offers_with_its_srgb_view_is_taken() {
        let mut srgb_view = configuration(TextureFormat::Bgra8Unorm);
        srgb_view.view_formats = vec![TextureFormat::Bgra8UnormSrgb];

        assert!(check_configuration(&srgb_view, &capabilities()).is_ok());
    }

    #[test]
    fn a_format_the_target_does_not_offer_is_refused() {
        let rgba = configuration(TextureFormat::Rgba8Unorm);

        assert!(matches!(
            check_configuration(&rgba, &capabilities()),
            Err(ConfigureSurfaceError::UnsupportedFormat { .. })
        ));
    }

    #[test]
    fn a_view_format_of_another_layout_is_refused() {
        let mut rgba_view = configuration(TextureFormat::Bgra8Unorm);
        rgba_view.view_formats = vec![TextureFormat::Rgba8Unorm];

        assert!(matches!(
            check_configuration(&rgba_view, &capabilities()),
            Err(ConfigureSurfaceError::InvalidViewFormat(..))
        ));
    }

    #[test]
    fn a_usage_the_target_does_not_offer_is_refused() {
        let mut storage = configuration(TextureFormat::Bgra8Unorm);
        storage.usage |= TextureUsages::STORAGE_BINDING;

        assert!(matches!(
            check_configuration(&storage, &capabilities()),
            Err(ConfigureSurfaceError::UnsupportedUsage { .. })
        ));
    }

    #[test]
    fn a_configuration_of_no_area_is_refused() {
        let mut empty = configuration(TextureFormat::Bgra8Unorm);
        empty.width = 0;

        assert!(matches!(
            check_configuration(&empty, &capabilities()),
            Err(ConfigureSurfaceError::ZeroArea)
        ));
    }
}
