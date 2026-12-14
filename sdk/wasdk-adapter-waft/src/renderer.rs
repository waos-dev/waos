//! Shared `valo::Context` + `wasdk-wgpu` device/queue/surface renderer and software image loader.

use std::cell::RefCell;
use std::sync::Arc;

use valo_codec::ImageLoader;
use valo_codec_software::SoftwareDecoder;
use waft_embedder::Picture;
use wasdk::views::View;

const SURFACE_USAGE: wgpu::TextureUsages =
    wgpu::TextureUsages::RENDER_ATTACHMENT.union(wgpu::TextureUsages::COPY_SRC);

pub(crate) struct Renderer {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    context: RefCell<valo::Context>,
    image_loader: ImageLoader,
}

/// Outcome of attempting to acquire a surface drawable and render a frame into it.
pub(crate) enum DrawOutcome {
    Ready(wgpu::SurfaceTexture),
    /// Transient backpressure (`Timeout`) or reconfigured surface (`Outdated`/`Lost`): schedule a
    /// retry frame.
    Retry,
    /// View is occluded or surface failed validation: do not spin.
    Skip,
}

impl Renderer {
    pub(crate) async fn new() -> Self {
        let instance = wasdk_wgpu::instance();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .expect("WaOS host provides a GPU adapter");
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("waft.wasdk"),
                required_limits: wgpu::Limits::default().or_worse_values_from(&adapter.limits()),
                ..Default::default()
            })
            .await
            .expect("WaOS host provides a GPU device");

        let mut context = valo::Context::new(device.clone(), queue.clone());
        context.set_hide_missing_glyphs(true);
        let image_loader = ImageLoader::new(
            context.image_context().clone(),
            vec![Box::new(SoftwareDecoder)],
        );

        Self {
            instance,
            adapter,
            device,
            queue,
            context: RefCell::new(context),
            image_loader,
        }
    }

    pub(crate) fn image_loader(&self) -> ImageLoader {
        self.image_loader.clone()
    }

    pub(crate) fn import_pixels(&self, pixels: valo::PixelBuffer) -> Option<waft_embedder::Image> {
        self.context
            .borrow()
            .image_context()
            .upload_pixels(pixels, true)
            .ok()
    }

    pub(crate) fn picture_to_image_sync(
        &self,
        picture: &Picture,
        width: u32,
        height: u32,
    ) -> Option<waft_embedder::Image> {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("waft.picture_snapshot"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.render(picture, &texture, valo::Color::TRANSPARENT);
        self.context
            .borrow()
            .image_context()
            .import_texture(texture, true)
            .ok()
    }

    pub(crate) fn surface(&self, view: &Arc<View>) -> wgpu::Surface<'static> {
        let surface = self
            .instance
            .create_surface(Arc::clone(view))
            .expect("WaOS host creates a GPU surface for view");
        let metrics = view.metrics();
        let format = surface
            .get_capabilities(&self.adapter)
            .formats
            .into_iter()
            .next()
            .unwrap_or(wgpu::TextureFormat::Bgra8Unorm);
        let config = wgpu::SurfaceConfiguration {
            usage: SURFACE_USAGE,
            format,
            width: metrics.width.max(1),
            height: metrics.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&self.device, &config);
        surface
    }

    pub(crate) fn draw(
        &self,
        picture: &Picture,
        surface: &wgpu::Surface<'_>,
        size: [u32; 2],
        clear: valo::Color,
    ) -> DrawOutcome {
        let width = size[0].max(1);
        let height = size[1].max(1);
        self.configure_at(surface, [width, height]);
        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Occluded => return DrawOutcome::Skip,
            wgpu::CurrentSurfaceTexture::Timeout => return DrawOutcome::Retry,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                if let Some(config) = surface.get_configuration() {
                    surface.configure(&self.device, &config);
                }
                return DrawOutcome::Retry;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                eprintln!("wasdk-adapter-waft: surface validation error acquiring frame");
                return DrawOutcome::Skip;
            }
        };
        self.render(picture, &frame.texture, clear);
        DrawOutcome::Ready(frame)
    }

    pub(crate) fn present(&self, frame: wgpu::SurfaceTexture) {
        self.queue.present(frame);
    }

    fn render(&self, picture: &Picture, texture: &wgpu::Texture, clear: valo::Color) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.context.borrow_mut().render(
            picture,
            &valo::RenderTarget {
                view: &view,
                texture,
                format: texture.format(),
                size: [texture.width(), texture.height()],
                clear: Some(clear),
            },
        );
    }

    fn configure_at(&self, surface: &wgpu::Surface<'_>, [width, height]: [u32; 2]) {
        if let Some(mut config) = surface.get_configuration()
            && (config.width != width || config.height != height)
        {
            config.width = width;
            config.height = height;
            surface.configure(&self.device, &config);
        }
    }
}
