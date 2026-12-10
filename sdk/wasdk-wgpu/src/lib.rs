//! A [`wgpu`] backend over the engine's `wasdk:gpu`, for a program built as a component.
//!
//! wgpu's `custom` feature lets an external crate implement its dispatch traits. This crate
//! implements them over the [`wasdk::gpu`] bindings, so anything written against the `wgpu` API
//! (valo, and the Waft UI framework through it) runs in a component unchanged. `wasdk:gpu` is
//! wgpu's model as WIT, so each dispatch call is one call of the WIT, which the engine serves with
//! one call of wgpu-core: each wgpu object owns the engine's resource behind it and drops it with
//! itself, descriptors borrow those resources for the duration of a call, and values convert case
//! for case (`convert`). What wgpu-core refuses goes to the device's error scopes, or else to its
//! uncaptured-error handler, as with wgpu's own backend.
//!
//! ```ignore
//! let instance = wasdk_wgpu::instance();
//! let adapter = instance.request_adapter(&wgpu::RequestAdapterOptions::default()).await?;
//! // wgpu's defaults within what the adapter has: a limit past the adapter's is refused, as with
//! // wgpu's own backends, and some adapters, as the iOS simulator's, fall below the defaults.
//! let required_limits = wgpu::Limits::default().or_worse_values_from(&adapter.limits());
//! let descriptor = wgpu::DeviceDescriptor { required_limits, ..Default::default() };
//! let (device, queue) = adapter.request_device(&descriptor).await?;
//!
//! // A view is the window a surface is made for, shared with it as any window is:
//! let view = std::sync::Arc::new(view);
//! let surface = instance.create_surface(view.clone())?;
//! let metrics = view.metrics();
//! let config = surface.get_default_config(&adapter, metrics.width, metrics.height).unwrap();
//! surface.configure(&device, &config);
//!
//! // Each frame:
//! let wgpu::CurrentSurfaceTexture::Success(frame) = surface.get_current_texture() else { .. };
//! // ...draw into `frame.texture` and submit...
//! view.set_layers(&layers); // a program with composition layers
//! queue.present(frame); // presents the view
//!
//! // What makes GPU memory for the program makes it for a device, the GPU's it is on:
//! let decoders = wasdk_wgpu::video_decoders(&device);
//! let allocator = wasdk_wgpu::hardware_buffer_allocator(&device);
//!
//! // A hardware buffer is drawn into and sampled through a texture imported of it on the device,
//! // and a video frame's planes each through a texture and the aspect that is the plane:
//! let texture = wasdk_wgpu::import_texture(&device, &buffer);
//! let planes = wasdk_wgpu::import_planes(&device, &video_frame.hardware_buffer());
//! ```
//!
//! # Drawing on a view
//!
//! A view is drawn on through wgpu's surface, the one way this crate draws on one (`surface`): a
//! view is the window `Instance::create_surface` takes, by the window handle `wasdk` gives it, or
//! any window over one that answers the view's handle as its own, so a framework's renderer that
//! makes its surface from a window's handles runs unchanged. The surface is the view's own
//! (`view.surface()`): its capabilities say what the engine serves, `configure` sets the frames'
//! size, whatever the view's own, and `get_current_texture` answers `Occluded` while the view is
//! not on screen and `Validation` while the frame taken last is still held. `Queue::present`
//! presents the view, with the layers it holds beneath it (`view.set_layers`); a frame dropped
//! without a present is discarded, as with wgpu's own backends.
//!
//! # What `wasdk:gpu` leaves out
//!
//! Only wgpu's safe API reaches the engine. Each of these panics at the call, naming it:
//!
//! - **Surfaces on anything but a view.** `Instance::create_surface` with a window handle that is
//!   not a view's, or a target that is not a window handle: wgpu gives a backend of its own no
//!   way to make the `CreateSurfaceError` it would answer.
//! - **The experimental features**, which wgpu makes a program accept undefined behaviour to turn
//!   on: ray tracing (acceleration structures, their bindings, `BufferUsages::BLAS_INPUT |
//!   TLAS_INPUT` and the ray tracing stages), mesh shaders (`create_mesh_pipeline`,
//!   `draw_mesh_tasks*`, the task and mesh stages) and cooperative matrices. A required feature
//!   the WIT has no case for fails `request_device` with a [`wgpu::RequestDeviceError`]; the
//!   limits of the experimental features are not asked for and stay at wgpu's defaults.
//! - **What skips validation:** passthrough shaders (`create_shader_module_passthrough`) and
//!   pipeline caches (`create_pipeline_cache`, a pipeline descriptor's `cache`), which the engine
//!   keeps for every program alike.
//! - **Browser-only entry points:** `Queue::copy_external_image_to_texture` and a mapped range's
//!   `as_uint8array`.
//! - **SPIR-V and GLSL sources without this crate's `spirv` and `glsl` features**, which name
//!   wgpu's variants for them; with them, the engine's naga reads both.
//!
//! These are accepted, and do what the engine does instead: `ShaderRuntimeChecks` (naga's bounds
//! checks always run), `PipelineCompilationOptions::zero_initialize_workgroup_memory` (the engine
//! always zeroes), `LoadOp::DontCare` (it clears, as wgpu's backend for the web does), and the
//! engine's own hints and tools, `DeviceDescriptor::trace`,
//! `RequestAdapterOptions::apply_limit_buckets`, `start/stop_graphics_debugger_capture`,
//! `get_internal_counters` (empty) and `generate_allocator_report` (none). `transition_resources`
//! does nothing, as wgpu-core tracks resource state itself. A shader given as naga's module
//! (`ShaderSource::Naga`), which has no stable form to cross the boundary in, is written as WGSL
//! here first.
//!
//! # Where the semantics differ from wgpu-core
//!
//! - **Mapping copies, once each way.** The boundary shares no memory: a mapping's range is copied
//!   in once, at the first `get_mapped_range`, and what the program wrote is copied back once, at
//!   `unmap`; the views are copies of that one in the program's memory, so drop every
//!   `BufferViewMut` before `unmap`, as wgpu requires. A buffer the GPU never writes, `MAP_WRITE`
//!   with nothing but `COPY_SRC`, is never copied in: the program's own last copy is its bytes.
//!   Nor is a buffer made mapped (`mapped_at_creation`), which is zeros, so `create_buffer_init`
//!   sends its data once. A range outside the mapping panics, where wgpu-core answers a
//!   [`wgpu::MapRangeError`], which no backend outside wgpu can make.
//! - **Uncaptured errors arrive at the program's next `Device::poll`, `Queue::submit` or
//!   `Instance::poll_all`**, where wgpu-core reports each at the call that made it: each goes to
//!   the handler set with `on_uncaptured_error`, or else panics, as wgpu's default handler does.
//!   A mapping's and submitted work's callbacks, and the device-lost callback, run at those same
//!   calls, as with wgpu's own backend: each once, in the order asked, so code that awaits a
//!   mapping and never polls or submits is never answered, as on native wgpu. The request reaches
//!   the engine at the call, so an `unmap` aborts a mapping not yet answered, running its callback
//!   at once, and submitted work is told done once the work submitted before the ask is. Nothing
//!   runs on a task of its own, so a device opened inside a `wasdk::block_on` lets it return.
//! - **`Queue::write_buffer_with` answers `None` without reporting an error**, for a buffer without
//!   `COPY_DST`, an offset or size not aligned to `COPY_BUFFER_ALIGNMENT`, or a write past the
//!   buffer's end, checked here as wgpu's backend for the web checks it; wgpu-core's backend also
//!   reports it to the error scopes.

/// Recovers this backend's object from the wgpu API type or dispatch wrapper carrying it; an
/// object from another wgpu backend is a programming error.
macro_rules! downcast {
    ($ty:ident: api $api:ty) => {
        impl $ty {
            #[allow(dead_code)]
            pub(crate) fn of(api: &$api) -> &Self {
                api.as_custom::<Self>().expect(concat!(
                    "wasdk-wgpu: a ",
                    stringify!($api),
                    " from another wgpu backend"
                ))
            }
        }
    };
    ($ty:ident: dispatch $dispatch:ty) => {
        impl $ty {
            #[allow(dead_code)]
            pub(crate) fn of_dispatch(dispatch: &$dispatch) -> &Self {
                dispatch.as_custom::<Self>().expect(concat!(
                    "wasdk-wgpu: a ",
                    stringify!($dispatch),
                    " from another wgpu backend"
                ))
            }
        }
    };
    ($ty:ident: api $api:ty, dispatch $dispatch:ty) => {
        downcast!($ty: api $api);
        downcast!($ty: dispatch $dispatch);
    };
}

mod adapter;
mod binding;
mod buffer;
mod command;
pub mod convert;
mod device;
mod device_lost;
mod instance;
mod left_out;
mod pass;
mod pipeline;
mod query;
mod queue;
mod runtime;
mod sampler;
mod shader;
mod surface;
mod texture;
mod uncaptured_errors;

use wgpu::custom::InstanceInterface;

pub use device::WasdkDevice;
pub use instance::WasdkInstance;
pub use surface::{WasdkSurface, WasdkSurfaceOutputDetail};
pub use texture::WasdkTexture;

/// The wgpu instance over the engine's `wasdk:gpu`. `wgpu::Instance::new` on this target has no
/// backend; this is the one to use.
pub fn instance() -> wgpu::Instance {
    let descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    wgpu::Instance::from_custom(<WasdkInstance as InstanceInterface>::new(descriptor))
}
