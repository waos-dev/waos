//! Windows OS integration: zero-copy D3D12 shared NT handle <-> DirectComposition `SharedTexture`
//! allocation, `wgpu-core` DX12 texture import, and `COMMON` (`TextureUses::PRESENT`) handover.

// Calling Win32 D3D12 APIs, COM `SetPrivateDataInterface`, and `wgpu_hal::dx12` requires `unsafe`.
#![allow(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use waft_embedder::{
    GpuId, HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, HardwareBufferUsage,
    ImageError, ImageErrorKind, PlatformRef,
};
use waft_embedder_winit::SharedTexture;
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_hal::api::Dx12;
use wgpu_types::{TextureFormat, TextureUsages, TextureUses};
use windows::Win32::Foundation::{GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Device, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::System::Com::{IAgileObject, IAgileObject_Impl};
use windows::core::{GUID, IUnknown, PCWSTR, implement};

use super::SurfaceTextureSpec;

const SURFACE_FORMATS: &[TextureFormat] =
    &[TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb];

/// Private-data GUID attaching a [`ReleaseOnDrop`] COM holder to an imported `ID3D12Resource`.
const RELEASE_DATA: GUID = GUID::from_u128(0x5a8f3c41_0b7e_4d2a_9c61_3e7f1d2b8a90);

pub(super) fn init_logging() {}

pub(super) fn surface_hardware_buffer_format() -> HardwareBufferFormat {
    HardwareBufferFormat::Bgra8
}

pub(super) fn surface_texture_formats() -> &'static [TextureFormat] {
    SURFACE_FORMATS
}

pub(super) fn gpu_device_opener() -> Option<Arc<dyn DeviceOpener>> {
    None
}

pub(super) fn hardware_buffer_allocator(
    platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    if let Some(alloc) = platform
        .gpu(None)
        .and_then(|gpu| gpu.hardware_buffer_allocator())
    {
        return Some(alloc);
    }
    let compositor_gpu = platform
        .compositor()
        .and_then(|compositor| compositor.accepted_buffers().gpu());
    Some(Arc::new(D3D12SharedTextureAllocator {
        gpu: compositor_gpu,
    }))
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
        "opaque persistent mount `{}` is not supported on Windows",
        stored.id
    ))
}

pub(super) fn is_hardware_buffer_busy(_buffer: &Arc<dyn HardwareBuffer>) -> bool {
    false
}

pub(super) fn prune_stale_restorable_tasks(_platform: &PlatformRef) {}

struct D3D12SharedTextureAllocator {
    gpu: Option<GpuId>,
}

impl HardwareBufferAllocator for D3D12SharedTextureAllocator {
    fn allocate(
        &self,
        width: u32,
        height: u32,
        format: HardwareBufferFormat,
        usage: HardwareBufferUsage,
    ) -> Result<Arc<dyn HardwareBuffer>, ImageError> {
        if format != HardwareBufferFormat::Bgra8 {
            return Err(ImageError::new(
                ImageErrorKind::Unsupported,
                format!("Windows shared textures only support Bgra8, got {format:?}"),
            ));
        }
        if width == 0 || height == 0 {
            return Err(ImageError::new(
                ImageErrorKind::Other,
                "shared texture dimensions must be non-zero",
            ));
        }
        let handle = create_shared_texture_handle([width, height], self.gpu)
            .map_err(|msg| ImageError::new(ImageErrorKind::Other, msg))?;
        Ok(Arc::new(SharedTexture::new(handle, [width, height], usage)))
    }
}

struct Maker(ID3D12Device);

// SAFETY: D3D12 `ID3D12Device` methods are documented free-threaded.
unsafe impl Send for Maker {}

static MAKERS: LazyLock<Mutex<HashMap<Option<GpuId>, Result<Maker, String>>>> =
    LazyLock::new(Mutex::default);

fn create_maker(gpu: Option<GpuId>) -> Result<Maker, String> {
    let mut descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu_types::Backends::DX12;
    let instance = Global::new("waos-win-shared-textures", descriptor, None);

    let adapter = match gpu {
        Some(target_gpu) => find_adapter_by_gpu(&instance, target_gpu)
            .ok_or_else(|| format!("no D3D12 adapter matching compositor GPU {target_gpu:?}"))?,
        None => instance
            .request_adapter(
                &wgpu_types::RequestAdapterOptions {
                    power_preference: wgpu_types::PowerPreference::HighPerformance,
                    ..Default::default()
                },
                wgpu_types::Backends::DX12,
                None,
            )
            .map_err(|e| format!("failed to request D3D12 adapter: {e}"))?,
    };
    let (device, _queue) = instance
        .adapter_request_device(adapter, &Default::default(), None, None)
        .map_err(|e| format!("failed to open D3D12 maker device: {e}"))?;
    let raw = unsafe { instance.device_as_hal::<Dx12>(device) }
        .map(|hal| hal.raw_device().clone())
        .ok_or_else(|| "maker device is not backed by D3D12".to_owned())?;
    // Keep the process-wide Global alive so the cloned `ID3D12Device` stays valid.
    std::mem::forget(instance);
    Ok(Maker(raw))
}

fn find_adapter_by_gpu(instance: &Global, target: GpuId) -> Option<AdapterId> {
    let adapters = instance.enumerate_adapters(wgpu_types::Backends::DX12, false);
    let found = adapters
        .iter()
        .copied()
        .find(|&id| adapter_gpu_id(instance, id) == Some(target));
    for &id in adapters.iter().filter(|&&id| Some(id) != found) {
        instance.adapter_drop(id);
    }
    found
}

fn adapter_gpu_id(instance: &Global, adapter: AdapterId) -> Option<GpuId> {
    let hal = unsafe { instance.adapter_as_hal::<Dx12>(adapter) }?;
    let desc = unsafe { hal.raw_adapter().GetDesc1() }.ok()?;
    let luid = desc.AdapterLuid;
    Some(GpuId::Luid {
        low: luid.LowPart,
        high: luid.HighPart,
    })
}

fn create_shared_texture_handle(size: [u32; 2], gpu: Option<GpuId>) -> Result<OwnedHandle, String> {
    let mut makers = MAKERS.lock().unwrap_or_else(|p| p.into_inner());
    let maker = makers
        .entry(gpu)
        .or_insert_with(|| create_maker(gpu))
        .as_ref()
        .map_err(Clone::clone)?;

    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let mut resource: Option<ID3D12Resource> = None;
    unsafe {
        maker.0.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_SHARED,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut resource,
        )
    }
    .map_err(|e| format!("D3D12 CreateCommittedResource failed: {e}"))?;
    let resource = resource.ok_or_else(|| "D3D12 returned null shared resource".to_owned())?;
    let handle = unsafe {
        maker
            .0
            .CreateSharedHandle(&resource, None, GENERIC_ALL.0, PCWSTR::null())
    }
    .map_err(|e| format!("D3D12 CreateSharedHandle failed: {e}"))?;
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// COM holder keeping the `HardwareBuffer` alive until D3D12 destroys the imported resource.
#[implement(IAgileObject)]
struct ReleaseOnDrop(Mutex<Option<Arc<dyn HardwareBuffer>>>);

impl IAgileObject_Impl for ReleaseOnDrop_Impl {}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            let _ = guard.take();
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
    let shared = any
        .downcast_ref::<SharedTexture>()
        .ok_or_else(|| "hardware buffer is not a Windows SharedTexture".to_owned())?;

    let resource = {
        let hal = unsafe { gpu.device_as_hal::<Dx12>(device_id) }
            .ok_or_else(|| "wgpu device is not backed by D3D12".to_owned())?;
        let mut resource: Option<ID3D12Resource> = None;
        unsafe {
            hal.raw_device()
                .OpenSharedHandle(HANDLE(shared.handle().as_raw_handle()), &mut resource)
        }
        .map_err(|e| format!("D3D12 OpenSharedHandle failed: {e}"))?;
        resource.ok_or_else(|| "D3D12 OpenSharedHandle returned null resource".to_owned())?
    };

    let holder: IUnknown = ReleaseOnDrop(Mutex::new(Some(buffer.clone()))).into();
    unsafe { resource.SetPrivateDataInterface(&RELEASE_DATA, &holder) }
        .map_err(|e| format!("D3D12 SetPrivateDataInterface failed: {e}"))?;

    let size = wgpu_types::Extent3d {
        width: spec.width,
        height: spec.height,
        depth_or_array_layers: 1,
    };
    let hal_texture = unsafe {
        wgpu_hal::dx12::Device::texture_from_raw(
            resource,
            spec.format,
            wgpu_types::TextureDimension::D2,
            size,
            1,
            1,
        )
    };
    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(Cow::Borrowed("waos-win-composition-surface")),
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
            TextureUses::PRESENT,
            None,
        )
    };
    if let Some(err) = err {
        return Err(format!("create_texture_from_hal failed: {err:?}"));
    }
    Ok(texture_id)
}

pub(super) fn acquire_surface_texture(
    _gpu: &Global,
    _device_id: DeviceId,
    _queue_id: QueueId,
    _texture_id: TextureId,
    _usage: TextureUsages,
) -> Result<(), String> {
    Ok(())
}

pub(super) fn release_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    _usage: TextureUsages,
) -> Result<Option<wgpu_core::SubmissionIndex>, String> {
    let label = Some(Cow::Borrowed("waos-win-surface-release"));
    let (encoder, err) = gpu.device_create_command_encoder(
        device_id,
        &wgpu_types::CommandEncoderDescriptor {
            label: label.clone(),
        },
        None,
    );
    if let Some(err) = err {
        gpu.command_encoder_drop(encoder);
        return Err(format!("create release encoder failed: {err}"));
    }
    let transitioned = gpu.command_encoder_transition_resources(
        encoder,
        std::iter::empty(),
        std::iter::once(wgpu_types::TextureTransition {
            texture: texture_id,
            selector: None,
            state: TextureUses::PRESENT,
        }),
    );
    if let Err(err) = transitioned {
        gpu.command_encoder_drop(encoder);
        return Err(format!("transition_resources to COMMON failed: {err}"));
    }
    let (cmd, err) = gpu.command_encoder_finish(
        encoder,
        &wgpu_types::CommandBufferDescriptor { label },
        None,
    );
    gpu.command_encoder_drop(encoder);
    if let Some((_, err)) = err {
        gpu.command_buffer_drop(cmd);
        return Err(format!("finish release command buffer failed: {err}"));
    }
    let res = gpu
        .queue_submit(queue_id, &[cmd])
        .map_err(|(_, e)| format!("release queue_submit failed: {e}"));
    gpu.command_buffer_drop(cmd);
    res.map(Some)
}

pub(super) fn surface_pool_capacity(max_frame_latency: usize) -> usize {
    max_frame_latency + 1
}

pub(super) fn present_requires_gpu_completion() -> bool {
    true
}

pub(super) fn wait_until_scheduled(_gpu: &Global, _queue_id: QueueId) {}

pub(super) fn activate_application() {}

pub(super) struct ActivityGuard;

pub(super) fn begin_user_activity(_reason: &str) -> Option<ActivityGuard> {
    None
}
