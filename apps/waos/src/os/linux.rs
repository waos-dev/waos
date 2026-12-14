//! Linux OS integration: zero-copy GBM DMA-BUF <-> Vulkan `wgpu-core` texture import,
//! `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` implicit fence synchronization, and
//! `VK_QUEUE_FAMILY_FOREIGN_EXT` Wayland compositor handover.

// Importing DMA-BUF fds into Vulkan, polling sync-file ioctls, and recording raw queue barriers
// require `unsafe`.
#![allow(unsafe_code)]

use std::borrow::Cow;
use std::ffi::CStr;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use ash::vk;
use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef};
use waft_embedder_winit::DmabufBuffer;
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::instance::RequestDeviceError;
use wgpu_hal::api::Vulkan;
use wgpu_types::{TextureFormat, TextureUsages, TextureUses};

use super::SurfaceTextureSpec;

/// Vulkan 1.1+ extensions required to import Linux DMA-BUF memory with explicit DRM format
/// modifiers and transfer queue-family ownership to/from the Wayland compositor.
const IMPORT_EXTENSIONS: [&CStr; 4] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
    ash::ext::image_drm_format_modifier::NAME,
    ash::ext::queue_family_foreign::NAME,
];

const SURFACE_FORMATS: &[TextureFormat] =
    &[TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb];

#[repr(C)]
struct ExportSyncFile {
    flags: u32,
    fd: i32,
}

const DMA_BUF_SYNC_WRITE: u32 = 2;
const DMA_BUF_IOCTL_EXPORT_SYNC_FILE: u64 =
    (3u64 << 30) | ((size_of::<ExportSyncFile>() as u64) << 16) | ((b'b' as u64) << 8) | 2;

pub(super) fn init_logging() {}

pub(super) fn surface_hardware_buffer_format() -> HardwareBufferFormat {
    HardwareBufferFormat::Bgra8
}

pub(super) fn surface_texture_formats() -> &'static [TextureFormat] {
    SURFACE_FORMATS
}

pub(super) fn gpu_device_opener() -> Option<Arc<dyn DeviceOpener>> {
    Some(Arc::new(LinuxVulkanDeviceOpener))
}

pub(super) fn hardware_buffer_allocator(
    platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    platform
        .gpu(None)
        .and_then(|gpu| gpu.hardware_buffer_allocator())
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
        "opaque persistent mount `{}` is not supported on Linux",
        stored.id
    ))
}

pub(super) fn is_hardware_buffer_busy(_buffer: &Arc<dyn HardwareBuffer>) -> bool {
    false
}

pub(super) fn prune_stale_restorable_tasks(_platform: &PlatformRef) {}

/// Opens guest Vulkan devices with Linux DMA-BUF external-memory import extensions enabled when
/// supported by the physical device.
struct LinuxVulkanDeviceOpener;

impl DeviceOpener for LinuxVulkanDeviceOpener {
    fn open(
        &self,
        instance: &Global,
        adapter: AdapterId,
        descriptor: &wgpu_types::DeviceDescriptor<wgpu_core::Label<'static>>,
    ) -> Result<(DeviceId, QueueId), RequestDeviceError> {
        let Some(hal_adapter) = (unsafe { instance.adapter_as_hal::<Vulkan>(adapter) }) else {
            return instance.adapter_request_device(adapter, descriptor, None, None);
        };
        if !adapter_supports_import(&hal_adapter) {
            return instance.adapter_request_device(adapter, descriptor, None, None);
        }

        let adapter_limits = instance
            .adapter_limits(adapter)
            .unwrap_or_else(|_| wgpu_types::Limits::default());
        let adapter_features = instance
            .adapter_features(adapter)
            .unwrap_or_else(|_| wgpu_types::Features::empty());
        let memory_hints = descriptor.memory_hints.clone();
        let mut features = descriptor.required_features;
        if features.is_empty() {
            features = wgpu_types::Features::empty();
        }
        let open = unsafe {
            hal_adapter.open_with_callback(
                features & adapter_features,
                &descriptor.required_limits,
                &memory_hints,
                Some(Box::new(|args| {
                    for ext in IMPORT_EXTENSIONS {
                        if !args.extensions.contains(&ext) {
                            args.extensions.push(ext);
                        }
                    }
                })),
            )
        };
        let open = match open {
            Ok(open) => open,
            Err(err) => {
                tracing::warn!(
                    "failed to open Vulkan device with DMA-BUF extensions ({err}); falling back"
                );
                return instance.adapter_request_device(adapter, descriptor, None, None);
            }
        };
        let mut adjusted = descriptor.clone();
        adjusted.required_limits = adjusted
            .required_limits
            .or_better_values_from(&adapter_limits);
        unsafe { instance.create_device_from_hal(adapter, Box::new(open), &adjusted, None, None) }
    }
}

fn adapter_supports_import(adapter: &wgpu_hal::vulkan::Adapter) -> bool {
    let props = unsafe {
        adapter
            .shared_instance()
            .raw_instance()
            .get_physical_device_properties(adapter.raw_physical_device())
    };
    if props.api_version < vk::API_VERSION_1_1 {
        return false;
    }
    let available = unsafe {
        adapter
            .shared_instance()
            .raw_instance()
            .enumerate_device_extension_properties(adapter.raw_physical_device())
    }
    .unwrap_or_default();
    IMPORT_EXTENSIONS.iter().all(|needed| {
        available.iter().any(|ext| {
            let name = unsafe { CStr::from_ptr(ext.extension_name.as_ptr()) };
            name == *needed
        })
    })
}

/// Waits on the DMA-BUF's implicit read/write fences via `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` (Linux
/// 6.0+) so a Wayland compositor that sent `wl_buffer.release` early finishes reading first.
fn wait_dmabuf_writers_fence(fd: &OwnedFd) {
    let mut export = ExportSyncFile {
        flags: DMA_BUF_SYNC_WRITE,
        fd: -1,
    };
    let rc = unsafe {
        libc::ioctl(
            fd.as_raw_fd(),
            DMA_BUF_IOCTL_EXPORT_SYNC_FILE as _,
            &mut export,
        )
    };
    if rc != 0 || export.fd < 0 {
        return;
    }
    let sync_fd = unsafe { OwnedFd::from_raw_fd(export.fd) };
    let mut pfd = libc::pollfd {
        fd: sync_fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe {
        libc::poll(&mut pfd, 1, 2000);
    }
}

struct ImportedDmabufImage {
    device: ash::Device,
    image: vk::Image,
    memory: vk::DeviceMemory,
    _buffer: Arc<dyn HardwareBuffer>,
}

impl Drop for ImportedDmabufImage {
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
    let any: &dyn std::any::Any = &**buffer;
    let dmabuf = any
        .downcast_ref::<DmabufBuffer>()
        .ok_or_else(|| "hardware buffer is not a Linux DmabufBuffer".to_owned())?;

    wait_dmabuf_writers_fence(dmabuf.fd());

    let hal_texture = {
        let hal = unsafe { gpu.device_as_hal::<Vulkan>(device_id) }
            .ok_or_else(|| "wgpu device is not backed by Vulkan".to_owned())?;
        let mutable = spec
            .view_formats
            .iter()
            .any(|format| *format != TextureFormat::Bgra8Unorm);
        let imported = import_dmabuf_image(&hal, dmabuf, buffer, spec, mutable)?;
        let raw_image = imported.image;
        let hal_desc = wgpu_hal::TextureDescriptor {
            label: Some("waos-dmabuf-surface"),
            size: wgpu_types::Extent3d {
                width: spec.width,
                height: spec.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu_types::TextureDimension::D2,
            format: TextureFormat::Bgra8Unorm,
            usage: hal_uses(spec.usage),
            memory_flags: wgpu_hal::MemoryFlags::empty(),
            view_formats: spec.view_formats.to_vec(),
        };
        let release: wgpu_hal::DropCallback = Box::new(move || drop(imported));
        unsafe {
            hal.texture_from_raw(
                raw_image,
                &hal_desc,
                Some(release),
                wgpu_hal::vulkan::TextureMemory::External,
            )
        }
    };

    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(Cow::Borrowed("waos-dmabuf-surface")),
        size: wgpu_types::Extent3d {
            width: spec.width,
            height: spec.height,
            depth_or_array_layers: 1,
        },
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

fn import_dmabuf_image(
    hal: &wgpu_hal::vulkan::Device,
    dmabuf: &DmabufBuffer,
    buffer: &Arc<dyn HardwareBuffer>,
    spec: &SurfaceTextureSpec<'_>,
    mutable: bool,
) -> Result<ImportedDmabufImage, String> {
    let raw = hal.raw_device();
    let plane = [vk::SubresourceLayout {
        offset: u64::from(dmabuf.offset()),
        size: 0,
        row_pitch: u64::from(dmabuf.stride()),
        array_pitch: 0,
        depth_pitch: 0,
    }];
    let mut modifier_info = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
        .drm_format_modifier(dmabuf.modifier())
        .plane_layouts(&plane);
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let flags = if mutable {
        vk::ImageCreateFlags::MUTABLE_FORMAT
    } else {
        vk::ImageCreateFlags::empty()
    };
    let create = vk::ImageCreateInfo::default()
        .push_next(&mut external)
        .push_next(&mut modifier_info)
        .flags(flags)
        .image_type(vk::ImageType::TYPE_2D)
        .format(vk::Format::B8G8R8A8_UNORM)
        .extent(vk::Extent3D {
            width: spec.width,
            height: spec.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk_image_usage(spec.usage))
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED);

    let image = unsafe { raw.create_image(&create, None) }
        .map_err(|e| format!("vkCreateImage for DMA-BUF failed: {e}"))?;

    let req = unsafe { raw.get_image_memory_requirements(image) };
    let fd_ext =
        ash::khr::external_memory_fd::Device::new(hal.shared_instance().raw_instance(), raw);
    let mut fd_props = vk::MemoryFdPropertiesKHR::default();
    let props_res = unsafe {
        fd_ext.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            dmabuf.fd().as_raw_fd(),
            &mut fd_props,
        )
    };
    let mem_types = req.memory_type_bits & fd_props.memory_type_bits;
    if props_res.is_err() || mem_types == 0 {
        unsafe { raw.destroy_image(image, None) };
        return Err("DMA-BUF memory type incompatible with Vulkan image".to_owned());
    }

    let dup_fd = dmabuf.fd().try_clone().map_err(|e| {
        unsafe { raw.destroy_image(image, None) };
        format!("duplicating DMA-BUF fd failed: {e}")
    })?;
    let mut import_fd = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
        .fd(dup_fd.as_raw_fd());
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
    let alloc = vk::MemoryAllocateInfo::default()
        .push_next(&mut import_fd)
        .push_next(&mut dedicated)
        .allocation_size(req.size)
        .memory_type_index(mem_types.trailing_zeros());

    let memory = match unsafe { raw.allocate_memory(&alloc, None) } {
        Ok(memory) => {
            // Vulkan assumes ownership of `dup_fd` only when allocation succeeds.
            let _ = dup_fd.into_raw_fd();
            memory
        }
        Err(err) => {
            unsafe { raw.destroy_image(image, None) };
            return Err(format!("vkAllocateMemory for DMA-BUF failed: {err}"));
        }
    };

    let imported = ImportedDmabufImage {
        device: raw.clone(),
        image,
        memory,
        _buffer: buffer.clone(),
    };
    unsafe { raw.bind_image_memory(image, memory, 0) }
        .map_err(|e| format!("vkBindImageMemory for DMA-BUF failed: {e}"))?;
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
    usage: TextureUsages,
) -> Result<Option<wgpu_core::SubmissionIndex>, String> {
    let idx = submit_handover(
        gpu,
        device_id,
        queue_id,
        texture_id,
        handed_state(usage),
        HandoverDirection::Release,
    )?;
    Ok(Some(idx))
}

fn submit_handover(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    state: TextureUses,
    dir: HandoverDirection,
) -> Result<wgpu_core::SubmissionIndex, String> {
    let label = Some(Cow::Borrowed("waos-dmabuf-handover"));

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
    let layout = wgpu_hal::vulkan::conv::derive_image_layout(state, TextureFormat::Bgra8Unorm);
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

fn vk_image_usage(usage: TextureUsages) -> vk::ImageUsageFlags {
    let mut flags = vk::ImageUsageFlags::empty();
    if usage.contains(TextureUsages::RENDER_ATTACHMENT) {
        flags |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
    }
    if usage.contains(TextureUsages::COPY_SRC) {
        flags |= vk::ImageUsageFlags::TRANSFER_SRC;
    }
    if usage.contains(TextureUsages::COPY_DST) {
        flags |= vk::ImageUsageFlags::TRANSFER_DST;
    }
    if usage.contains(TextureUsages::TEXTURE_BINDING) {
        flags |= vk::ImageUsageFlags::SAMPLED;
    }
    if usage.contains(TextureUsages::STORAGE_BINDING) {
        flags |= vk::ImageUsageFlags::STORAGE;
    }
    flags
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

pub(super) fn surface_pool_capacity(max_frame_latency: usize) -> usize {
    max_frame_latency + 1
}

pub(super) fn present_requires_gpu_completion() -> bool {
    true
}

pub(super) fn wait_until_scheduled(_gpu: &Global, _queue_id: QueueId) {}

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
