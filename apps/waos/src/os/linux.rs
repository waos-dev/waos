//! Linux OS integration: zero-copy GBM DMA-BUF <-> Vulkan `wgpu-core` texture import,
//! `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` implicit fence synchronization, and
//! `VK_QUEUE_FAMILY_FOREIGN_EXT` Wayland compositor handover; and, for a device that imports no
//! dmabuf, frames read back into shared memory ([`shared_memory`]).
//!
//! A frame is a dmabuf where the compositor imports a linear BGRA one and the app's device was
//! opened with [`IMPORT_EXTENSIONS`]; shared memory otherwise, where the compositor maps it. The
//! dmabuf's image is made `MUTABLE_FORMAT` whenever the app draws through an sRGB view of it.

// Importing DMA-BUF fds into Vulkan, polling sync-file ioctls, mapping shared memory, and
// recording raw queue barriers require `unsafe`.
#![allow(unsafe_code)]

mod shared_memory;

use std::borrow::Cow;
use std::ffi::CStr;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use ash::vk;
use waft_embedder::AcceptedBuffers;
use waft_embedder::{
    GpuId, HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef,
};
use waft_embedder_winit::{DmabufBuffer, ShmBuffer};
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_core::instance::RequestDeviceError;
use wgpu_hal::api::Vulkan;
use wgpu_types::{TextureFormat, TextureUsages, TextureUses};

use super::{SurfaceRelease, SurfaceTextureSpec};
pub(super) use shared_memory::Readback;
use shared_memory::SharedMemoryAllocator;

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

/// The Vulkan formats a dmabuf frame's image is viewed in: its memory's, and its sRGB view's.
const VIEW_FORMATS: [vk::Format; 2] = [vk::Format::B8G8R8A8_UNORM, vk::Format::B8G8R8A8_SRGB];

/// `DRM_FORMAT_MOD_LINEAR`, the layout Waft's GBM allocator makes dmabufs in.
const MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID`, the driver's implicit layout, which Waft announces a linear buffer in.
const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

#[repr(C)]
struct ExportSyncFile {
    flags: u32,
    fd: i32,
}

const DMA_BUF_SYNC_WRITE: u32 = 2;
const DMA_BUF_IOCTL_EXPORT_SYNC_FILE: u64 =
    (3u64 << 30) | ((size_of::<ExportSyncFile>() as u64) << 16) | ((b'b' as u64) << 8) | 2;

pub(super) const GPU_BACKENDS: wgpu_types::Backends = wgpu_types::Backends::VULKAN;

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
    let compositor = platform.compositor()?;
    if !imports_linear_bgra(&compositor.accepted_buffers()) {
        return None;
    }
    platform
        .gpu(None)
        .and_then(|gpu| gpu.hardware_buffer_allocator())
}

/// Whether the compositor imports BGRA8 dmabufs in the linear layout Waft's GBM allocator makes:
/// as `DRM_FORMAT_MOD_LINEAR`, or as the driver's implicit layout offered alone.
fn imports_linear_bgra(accepted: &AcceptedBuffers) -> bool {
    accepted
        .gpu_memory
        .iter()
        .flat_map(|memory| &memory.formats)
        .any(|accepted| {
            accepted.format == HardwareBufferFormat::Bgra8
                && (accepted.modifiers.contains(&MOD_LINEAR)
                    || accepted.modifiers.contains(&MOD_INVALID))
        })
}

pub(super) fn shared_memory_allocator(
    platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    let compositor = platform.compositor()?;
    compositor
        .accepted_buffers()
        .shared_memory
        .then(|| Arc::new(SharedMemoryAllocator) as Arc<dyn HardwareBufferAllocator>)
}

pub(super) fn device_imports_gpu_memory(gpu: &Global, device_id: DeviceId) -> bool {
    unsafe { gpu.device_as_hal::<Vulkan>(device_id) }
        .is_some_and(|hal| device_supports_import(&hal))
}

/// Whether `device` was opened with the extensions that import a dmabuf and hand it over.
fn device_supports_import(device: &wgpu_hal::vulkan::Device) -> bool {
    let enabled = device.enabled_device_extensions();
    IMPORT_EXTENSIONS.iter().all(|ext| enabled.contains(ext))
}

/// Whether the fence the dmabuf's readers left, the compositor's among them, is still pending:
/// the sync file `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` (Linux 6.0+) exports, polled without waiting.
/// A compositor may send `wl_buffer.release` once its reads are queued, before they are done.
pub(super) fn has_pending_reads(buffer: &dyn HardwareBuffer) -> bool {
    let any: &dyn std::any::Any = buffer;
    let Some(dmabuf) = any.downcast_ref::<DmabufBuffer>() else {
        return false;
    };
    let mut export = ExportSyncFile {
        flags: DMA_BUF_SYNC_WRITE,
        fd: -1,
    };
    let rc = unsafe {
        libc::ioctl(
            dmabuf.fd().as_raw_fd(),
            DMA_BUF_IOCTL_EXPORT_SYNC_FILE as _,
            &mut export,
        )
    };
    if rc != 0 || export.fd < 0 {
        return false;
    }
    let sync_fd = unsafe { OwnedFd::from_raw_fd(export.fd) };
    let mut pfd = libc::pollfd {
        fd: sync_fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut pfd, 1, 0) == 0 }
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

pub(super) fn prune_stale_restorable_tasks(_platform: &PlatformRef) {}

/// The DRM render node `adapter` is, where it is Vulkan's and offers `VK_EXT_physical_device_drm`.
pub(super) fn adapter_gpu(instance: &Global, adapter: AdapterId) -> Option<GpuId> {
    let hal = unsafe { instance.adapter_as_hal::<Vulkan>(adapter) }?;
    if !hal
        .physical_device_capabilities()
        .supports_extension(ash::ext::physical_device_drm::NAME)
    {
        return None;
    }
    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
    // SAFETY: the adapter's own physical device, on the instance it was enumerated from, which
    // offers the extension whose properties are chained.
    unsafe {
        hal.shared_instance()
            .raw_instance()
            .get_physical_device_properties2(hal.raw_physical_device(), &mut properties);
    }
    (drm.has_render == vk::TRUE).then_some(GpuId::DrmRenderNode {
        major: drm.render_major as u32,
        minor: drm.render_minor as u32,
    })
}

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
        let missing = descriptor.required_features - instance.adapter_features(adapter);
        if !missing.is_empty() {
            return Err(RequestDeviceError::UnsupportedFeature(missing));
        }
        let Some(hal) = (unsafe { instance.adapter_as_hal::<Vulkan>(adapter) }) else {
            return instance.adapter_request_device(adapter, descriptor, None, None);
        };
        if !adapter_supports_import(&hal) {
            drop(hal);
            return instance.adapter_request_device(adapter, descriptor, None, None);
        }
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
        };
        drop(hal);
        match opened {
            Ok(opened) => unsafe {
                instance.create_device_from_hal(adapter, opened.into(), descriptor, None, None)
            },
            Err(error) => {
                tracing::warn!(
                    "opening a Vulkan device with dmabuf import failed ({error}); opening one without"
                );
                instance.adapter_request_device(adapter, descriptor, None, None)
            }
        }
    }
}

fn adapter_supports_import(adapter: &wgpu_hal::vulkan::Adapter) -> bool {
    let capabilities = adapter.physical_device_capabilities();
    capabilities.properties().api_version >= vk::API_VERSION_1_1
        && IMPORT_EXTENSIONS
            .iter()
            .all(|extension| capabilities.supports_extension(extension))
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
    if any.is::<ShmBuffer>() {
        return shared_memory::texture(gpu, device_id, spec);
    }
    let dmabuf = any
        .downcast_ref::<DmabufBuffer>()
        .ok_or_else(|| "hardware buffer is neither a dmabuf nor shared memory".to_owned())?;

    let hal_texture = {
        let hal = unsafe { gpu.device_as_hal::<Vulkan>(device_id) }
            .ok_or_else(|| "wgpu device is not backed by Vulkan".to_owned())?;
        if !device_supports_import(&hal) {
            return Err("Vulkan device was opened without dmabuf import extensions".to_owned());
        }
        let mutable = spec.format != TextureFormat::Bgra8Unorm
            || spec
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
            format: spec.format,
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
    let mut format_list = vk::ImageFormatListCreateInfo::default().view_formats(&VIEW_FORMATS);
    let mut create = vk::ImageCreateInfo::default()
        .push_next(&mut external)
        .push_next(&mut modifier_info);
    if mutable {
        create = create
            .push_next(&mut format_list)
            .flags(vk::ImageCreateFlags::MUTABLE_FORMAT);
    }
    let create = create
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
    buffer: &Arc<dyn HardwareBuffer>,
    usage: TextureUsages,
) -> Result<(), String> {
    let any: &dyn std::any::Any = &**buffer;
    if any.is::<ShmBuffer>() {
        return Ok(());
    }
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
    gpu: &Arc<Global>,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    buffer: &Arc<dyn HardwareBuffer>,
    usage: TextureUsages,
) -> Result<SurfaceRelease, String> {
    let any: &dyn std::any::Any = &**buffer;
    if any.is::<ShmBuffer>() {
        return shared_memory::copy_out(gpu, device_id, queue_id, texture_id, buffer);
    }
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

pub(super) fn finish_readback(readback: Readback) -> Result<(), String> {
    readback.finish()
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
