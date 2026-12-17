//! Android OS integration: zero-copy `AHardwareBuffer` <-> Vulkan `wgpu-core` texture import,
//! `VK_QUEUE_FAMILY_FOREIGN_EXT` compositor handover, and Vulkan device extension opener.

// Importing an `AHardwareBuffer` into Vulkan and recording raw queue-ownership barriers require `unsafe`.
#![allow(unsafe_code)]

use std::borrow::Cow;
use std::ffi::{CStr, CString};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use ash::vk;
use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef};
use waft_embedder_android::{AndroidHardwareBuffer, AndroidPlatform};
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::instance::RequestDeviceError;
use wgpu_hal::api::Vulkan;
use wgpu_types::{TextureFormat, TextureUsages, TextureUses};

use crate::logic::placement::WindowRestoration;

use super::{SurfaceRelease, SurfaceTextureSpec};

/// Vulkan extensions required to import `AHardwareBuffer` memory and transfer ownership to/from
/// SurfaceFlinger (`VK_QUEUE_FAMILY_FOREIGN_EXT`).
const IMPORT_EXTENSIONS: [&CStr; 2] = [
    ash::android::external_memory_android_hardware_buffer::NAME,
    ash::ext::queue_family_foreign::NAME,
];

const SURFACE_FORMATS: &[TextureFormat] =
    &[TextureFormat::Rgba8Unorm, TextureFormat::Rgba8UnormSrgb];

pub(super) const GPU_BACKENDS: wgpu_types::Backends = wgpu_types::Backends::VULKAN;

pub(super) fn adapter_gpu(
    _instance: &Global,
    _adapter: wgpu_core::id::AdapterId,
) -> Option<waft_embedder::GpuId> {
    None
}

pub(super) fn init_logging() {
    let _ = tracing::subscriber::set_global_default(AndroidLogcatSubscriber);
}

struct AndroidLogcatSubscriber;

struct MessageVisitor(String);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, "{}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.0, "{}={value}", field.name());
        }
    }
}

impl tracing::Subscriber for AndroidLogcatSubscriber {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::INFO
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let meta = event.metadata();
        let priority = match *meta.level() {
            tracing::Level::ERROR => ndk_sys::android_LogPriority::ANDROID_LOG_ERROR,
            tracing::Level::WARN => ndk_sys::android_LogPriority::ANDROID_LOG_WARN,
            tracing::Level::INFO => ndk_sys::android_LogPriority::ANDROID_LOG_INFO,
            tracing::Level::DEBUG => ndk_sys::android_LogPriority::ANDROID_LOG_DEBUG,
            tracing::Level::TRACE => ndk_sys::android_LogPriority::ANDROID_LOG_VERBOSE,
        };
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);
        let line = format!("[{}] {}", meta.target(), visitor.0);
        if let Ok(c_line) = CString::new(line.replace('\0', "")) {
            unsafe {
                ndk_sys::__android_log_write(
                    priority.0 as std::ffi::c_int,
                    c"waos".as_ptr(),
                    c_line.as_ptr(),
                );
            }
        }
    }

    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

pub(super) fn surface_hardware_buffer_format() -> HardwareBufferFormat {
    HardwareBufferFormat::Rgba8
}

pub(super) fn surface_texture_formats() -> &'static [TextureFormat] {
    SURFACE_FORMATS
}

pub(super) fn gpu_device_opener() -> Option<Arc<dyn DeviceOpener>> {
    Some(Arc::new(AndroidVulkanDeviceOpener))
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
        "opaque persistent mount `{}` is not supported on Android",
        stored.id
    ))
}

/// Removes stale non-primary Android Recents task cards left over from an earlier process run.
pub(super) fn prune_stale_restorable_tasks(platform: &PlatformRef) {
    let Some(android) = platform.downcast_ref::<AndroidPlatform>() else {
        return;
    };
    for window in android.restorable_windows() {
        let should_prune = window
            .initial_data()
            .and_then(WindowRestoration::parse)
            .is_some_and(|restored| !restored.is_primary);
        if should_prune {
            tracing::info!(
                initial_data = window.initial_data(),
                "removing stale extra Android task card from previous run"
            );
            window.remove();
        }
    }
}

/// Opens Vulkan 1.1+ guest devices with `VK_ANDROID_external_memory_android_hardware_buffer` and
/// `VK_EXT_queue_family_foreign` enabled so `AHardwareBuffer` swapchain frames can be imported.
struct AndroidVulkanDeviceOpener;

impl DeviceOpener for AndroidVulkanDeviceOpener {
    fn open(
        &self,
        instance: &Global,
        adapter: AdapterId,
        descriptor: &wgpu_types::DeviceDescriptor<wgpu_core::Label<'static>>,
    ) -> Result<(DeviceId, QueueId), RequestDeviceError> {
        let missing = descriptor.required_features - instance.adapter_features(adapter);
        if !missing.is_empty() {
            return Err(RequestDeviceError::UnsupportedFeature(missing));
        }
        if !can_import(instance, adapter) {
            tracing::warn!(
                "Vulkan adapter lacks AHardwareBuffer import extensions; falling back to default device"
            );
            return instance.adapter_request_device(adapter, descriptor, None, None);
        }

        let hal = unsafe { instance.adapter_as_hal::<Vulkan>(adapter) }.ok_or(
            RequestDeviceError::Device(wgpu_core::device::DeviceError::Lost),
        )?;
        let opened = unsafe {
            hal.open_with_callback(
                descriptor.required_features,
                &descriptor.required_limits,
                &descriptor.memory_hints,
                Some(Box::new(|arguments| {
                    for extension in IMPORT_EXTENSIONS {
                        if !arguments.extensions.contains(&extension) {
                            arguments.extensions.push(extension);
                        }
                    }
                })),
            )
        }
        .map_err(|error| {
            RequestDeviceError::Device(wgpu_core::device::DeviceError::from_hal(error))
        })?;
        drop(hal);

        unsafe { instance.create_device_from_hal(adapter, opened.into(), descriptor, None, None) }
    }
}

fn can_import(instance: &Global, adapter: AdapterId) -> bool {
    let Some(hal) = (unsafe { instance.adapter_as_hal::<Vulkan>(adapter) }) else {
        return false;
    };
    let capabilities = hal.physical_device_capabilities();
    capabilities.properties().api_version >= vk::API_VERSION_1_1
        && IMPORT_EXTENSIONS
            .iter()
            .all(|extension| capabilities.supports_extension(extension))
}

fn device_supports_import(device: &wgpu_hal::vulkan::Device) -> bool {
    let enabled = device.enabled_device_extensions();
    IMPORT_EXTENSIONS.iter().all(|ext| enabled.contains(ext))
}

struct ImportedImage {
    device: ash::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    _buffer: Arc<dyn HardwareBuffer>,
}

impl Drop for ImportedImage {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

pub(super) fn import_hardware_buffer_texture(
    gpu: &Global,
    device_id: DeviceId,
    buffer: &Arc<dyn HardwareBuffer>,
    spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    if !matches!(
        spec.format,
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
    ) {
        return Err(format!(
            "unsupported Android surface format: {:?}",
            spec.format
        ));
    }

    let any: &dyn std::any::Any = &**buffer;
    let ahb_buf = any
        .downcast_ref::<AndroidHardwareBuffer>()
        .ok_or_else(|| "hardware buffer is not an AndroidHardwareBuffer".to_owned())?;

    let size = wgpu_types::Extent3d {
        width: spec.width,
        height: spec.height,
        depth_or_array_layers: 1,
    };

    let hal_texture = {
        let hal = unsafe { gpu.device_as_hal::<Vulkan>(device_id) }
            .ok_or_else(|| "wgpu device is not backed by Vulkan".to_owned())?;
        if !device_supports_import(&hal) {
            return Err(
                "Vulkan device was opened without AHardwareBuffer import extensions".to_owned(),
            );
        }

        let mutable = spec
            .view_formats
            .iter()
            .any(|f| *f != TextureFormat::Rgba8Unorm)
            || spec.format != TextureFormat::Rgba8Unorm;
        let usage_flags = wgpu_hal::vulkan::conv::map_texture_usage(hal_uses(spec.usage));
        let imported = import_vk_image(&hal, ahb_buf, buffer.clone(), usage_flags, mutable)?;
        let raw_image = imported.image;

        let hal_descriptor = wgpu_hal::TextureDescriptor {
            label: Some("waos-composition-surface"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu_types::TextureDimension::D2,
            format: spec.format,
            usage: hal_uses(spec.usage),
            memory_flags: wgpu_hal::MemoryFlags::empty(),
            view_formats: spec.view_formats.to_vec(),
        };
        let release: wgpu_hal::DropCallback = Box::new(move || drop(imported));
        unsafe {
            hal.texture_from_raw(
                raw_image,
                &hal_descriptor,
                Some(release),
                wgpu_hal::vulkan::TextureMemory::External,
            )
        }
    };

    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(Cow::Borrowed("waos-composition-surface")),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu_types::TextureDimension::D2,
        format: spec.format,
        usage: spec.usage,
        view_formats: spec.view_formats.to_vec(),
    };

    let (texture_id, err) = unsafe {
        gpu.create_texture_from_hal(
            Box::new(hal_texture),
            device_id,
            &descriptor,
            handed_state(spec.usage),
            None,
        )
    };
    if let Some(err) = err {
        return Err(format!("create_texture_from_hal failed: {err:?}"));
    }
    Ok(texture_id)
}

fn import_vk_image(
    hal: &wgpu_hal::vulkan::Device,
    ahb_buf: &AndroidHardwareBuffer,
    held: Arc<dyn HardwareBuffer>,
    usage: vk::ImageUsageFlags,
    mutable: bool,
) -> Result<ImportedImage, String> {
    let raw = hal.raw_device();
    let ahb_ext = ash::android::external_memory_android_hardware_buffer::Device::new(
        hal.shared_instance().raw_instance(),
        raw,
    );
    let ahb_ptr = ahb_buf.buffer().as_ptr().cast::<vk::AHardwareBuffer>();

    let mut fmt_props = vk::AndroidHardwareBufferFormatPropertiesANDROID::default();
    let mut buf_props =
        vk::AndroidHardwareBufferPropertiesANDROID::default().push_next(&mut fmt_props);
    unsafe { ahb_ext.get_android_hardware_buffer_properties(ahb_ptr, &mut buf_props) }
        .map_err(|e| format!("vkGetAndroidHardwareBufferPropertiesANDROID failed: {e}"))?;
    let (allocation_size, memory_type_bits) =
        (buf_props.allocation_size, buf_props.memory_type_bits);
    if fmt_props.format != vk::Format::R8G8B8A8_UNORM {
        return Err(format!(
            "AHardwareBuffer format is {:?}, expected R8G8B8A8_UNORM",
            fmt_props.format
        ));
    }

    let desc = ahb_buf.buffer().describe();
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::ANDROID_HARDWARE_BUFFER_ANDROID);
    let flags = if mutable {
        vk::ImageCreateFlags::MUTABLE_FORMAT
    } else {
        vk::ImageCreateFlags::empty()
    };
    let create_info = vk::ImageCreateInfo::default()
        .push_next(&mut external)
        .flags(flags)
        .image_type(vk::ImageType::TYPE_2D)
        .format(vk::Format::R8G8B8A8_UNORM)
        .extent(vk::Extent3D {
            width: desc.width,
            height: desc.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    let image = unsafe { raw.create_image(&create_info, None) }
        .map_err(|e| format!("vkCreateImage failed: {e}"))?;

    let mut import_info = vk::ImportAndroidHardwareBufferInfoANDROID::default().buffer(ahb_ptr);
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
    let alloc_info = vk::MemoryAllocateInfo::default()
        .push_next(&mut import_info)
        .push_next(&mut dedicated)
        .allocation_size(allocation_size)
        .memory_type_index(memory_type_bits.trailing_zeros());
    let memory = match unsafe { raw.allocate_memory(&alloc_info, None) } {
        Ok(mem) => mem,
        Err(e) => {
            unsafe { raw.destroy_image(image, None) };
            return Err(format!("vkAllocateMemory for AHardwareBuffer failed: {e}"));
        }
    };

    let imported = ImportedImage {
        device: raw.clone(),
        image,
        memory,
        _buffer: held,
    };
    unsafe { raw.bind_image_memory(image, memory, 0) }
        .map_err(|e| format!("vkBindImageMemory failed: {e}"))?;
    Ok(imported)
}

#[derive(Clone, Copy)]
enum HandoverDirection {
    Acquire,
    Release,
}

pub(super) fn acquire_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    _buffer: &Arc<dyn HardwareBuffer>,
    usage: TextureUsages,
) -> Result<(), String> {
    submit_handover(
        gpu,
        device_id,
        queue_id,
        texture_id,
        handed_state(usage),
        HandoverDirection::Acquire,
    )?;
    Ok(())
}

pub(super) fn release_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    _buffer: &Arc<dyn HardwareBuffer>,
    usage: TextureUsages,
) -> Result<SurfaceRelease, String> {
    let idx = submit_handover(
        gpu,
        device_id,
        queue_id,
        texture_id,
        handed_state(usage),
        HandoverDirection::Release,
    )?;
    Ok(SurfaceRelease {
        submission: Some(idx),
        readback: None,
    })
}

fn submit_handover(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    state: TextureUses,
    dir: HandoverDirection,
) -> Result<wgpu_core::SubmissionIndex, String> {
    let label = Some(Cow::Borrowed("waos-ahb-handover"));

    let (move_enc, err) = gpu.device_create_command_encoder(
        device_id,
        &wgpu_types::CommandEncoderDescriptor {
            label: label.clone(),
        },
        None,
    );
    if let Some(err) = err {
        gpu.command_encoder_drop(move_enc);
        return Err(format!("create move encoder failed: {err}"));
    }
    let move_res = gpu.command_encoder_transition_resources(
        move_enc,
        std::iter::empty(),
        std::iter::once(wgpu_types::TextureTransition {
            texture: texture_id,
            selector: None,
            state,
        }),
    );
    if let Err(err) = move_res {
        gpu.command_encoder_drop(move_enc);
        return Err(format!("transition_resources failed: {err}"));
    }
    let (move_cb, err) = gpu.command_encoder_finish(
        move_enc,
        &wgpu_types::CommandBufferDescriptor {
            label: label.clone(),
        },
        None,
    );
    gpu.command_encoder_drop(move_enc);
    if let Some((_, err)) = err {
        gpu.command_buffer_drop(move_cb);
        return Err(format!("finish move command buffer failed: {err}"));
    }

    let image = match unsafe { gpu.texture_as_hal::<Vulkan>(texture_id) } {
        Some(tex) => unsafe { tex.raw_handle() },
        None => {
            gpu.command_buffer_drop(move_cb);
            return Err("surface texture is no longer alive".to_owned());
        }
    };
    let (raw_device, family) = {
        let Some(hal) = (unsafe { gpu.device_as_hal::<Vulkan>(device_id) }) else {
            gpu.command_buffer_drop(move_cb);
            return Err("handover requires a Vulkan device".to_owned());
        };
        (hal.raw_device().clone(), hal.queue_family_index())
    };
    let layout = wgpu_hal::vulkan::conv::derive_image_layout(state, TextureFormat::Rgba8Unorm);
    let subresource = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    let (barrier, src_stage, dst_stage) = match dir {
        HandoverDirection::Release => (
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(subresource)
                .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                .old_layout(layout)
                .new_layout(layout)
                .src_queue_family_index(family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT),
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
        ),
        HandoverDirection::Acquire => (
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(subresource)
                .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(layout)
                .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .dst_queue_family_index(family),
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::ALL_COMMANDS,
        ),
    };

    let (xfer_enc, err) = gpu.device_create_command_encoder(
        device_id,
        &wgpu_types::CommandEncoderDescriptor {
            label: label.clone(),
        },
        None,
    );
    if let Some(err) = err {
        gpu.command_encoder_drop(xfer_enc);
        gpu.command_buffer_drop(move_cb);
        return Err(format!("create transfer encoder failed: {err}"));
    }
    let recorded = unsafe {
        gpu.command_encoder_as_hal_mut::<Vulkan, _, _>(xfer_enc, |enc| {
            let enc = enc?;
            raw_device.cmd_pipeline_barrier(
                enc.raw_handle(),
                src_stage,
                dst_stage,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            Some(())
        })
    };
    if recorded.is_none() {
        gpu.command_encoder_drop(xfer_enc);
        gpu.command_buffer_drop(move_cb);
        return Err("failed to record Vulkan handover barrier".to_owned());
    }
    let (xfer_cb, err) = gpu.command_encoder_finish(
        xfer_enc,
        &wgpu_types::CommandBufferDescriptor { label },
        None,
    );
    gpu.command_encoder_drop(xfer_enc);
    if let Some((_, err)) = err {
        gpu.command_buffer_drop(xfer_cb);
        gpu.command_buffer_drop(move_cb);
        return Err(format!("finish transfer command buffer failed: {err}"));
    }

    let commands = match dir {
        HandoverDirection::Release => [move_cb, xfer_cb],
        HandoverDirection::Acquire => [xfer_cb, move_cb],
    };
    let result = gpu
        .queue_submit(queue_id, &commands)
        .map_err(|(_, e)| format!("handover queue_submit failed: {e}"));
    gpu.command_buffer_drop(move_cb);
    gpu.command_buffer_drop(xfer_cb);
    result
}

fn handed_state(usage: TextureUsages) -> TextureUses {
    if usage.contains(TextureUsages::RENDER_ATTACHMENT) {
        TextureUses::COLOR_TARGET
    } else if usage.contains(TextureUsages::COPY_DST) {
        TextureUses::COPY_DST
    } else if usage.contains(TextureUsages::TEXTURE_BINDING) {
        TextureUses::RESOURCE
    } else {
        TextureUses::COPY_SRC
    }
}

pub(super) fn autoreleasepool<R>(work: impl FnOnce() -> R) -> R {
    work()
}

fn hal_uses(usage: TextureUsages) -> TextureUses {
    [
        (TextureUsages::COPY_SRC, TextureUses::COPY_SRC),
        (TextureUsages::COPY_DST, TextureUses::COPY_DST),
        (TextureUsages::TEXTURE_BINDING, TextureUses::RESOURCE),
        (TextureUsages::RENDER_ATTACHMENT, TextureUses::COLOR_TARGET),
    ]
    .into_iter()
    .filter(|(flag, _)| usage.contains(*flag))
    .fold(TextureUses::empty(), |all, (_, hal)| all | hal)
}

pub(super) fn activate_application() {}

pub(super) struct ActivityGuard;

pub(super) fn begin_user_activity(_reason: &str) -> Option<ActivityGuard> {
    None
}
