//! Apple (macOS / iOS) OS integration: zero-copy `IOSurface` <-> Metal `wgpu-core` texture import.

// Wrapping an `IOSurface` in a Metal texture and importing it into `wgpu-core` requires `unsafe`.
#![allow(unsafe_code)]

use std::path::Path;
use std::sync::Arc;

use objc2_metal::{
    MTLCommandBuffer, MTLCommandQueue, MTLDevice, MTLPixelFormat, MTLStorageMode,
    MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef};
use waft_embedder_apple::hardware_buffers::SurfaceBuffer;
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, QueueId, TextureId};
use wgpu_types::{TextureFormat, TextureUsages};

use super::SurfaceTextureSpec;

const SURFACE_FORMATS: &[TextureFormat] =
    &[TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb];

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
    platform
        .gpu(None)
        .and_then(|gpu| gpu.hardware_buffer_allocator())
}

#[cfg(target_os = "ios")]
const IOS_BOOKMARK_SCHEME: &str = "ios-bookmark";

#[cfg(target_os = "ios")]
struct SecurityScopedGuard {
    url: objc2::rc::Retained<objc2_foundation::NSURL>,
    active: bool,
}

#[cfg(target_os = "ios")]
// SAFETY: `NSURL` is thread-safe for `stopAccessingSecurityScopedResource` teardown.
unsafe impl Send for SecurityScopedGuard {}
#[cfg(target_os = "ios")]
unsafe impl Sync for SecurityScopedGuard {}

#[cfg(target_os = "ios")]
impl Drop for SecurityScopedGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                self.url.stopAccessingSecurityScopedResource();
            }
        }
    }
}

#[cfg(target_os = "ios")]
pub(super) fn attach_persistent_mount(
    target: ExternalTarget,
    path: &Path,
    is_directory: bool,
) -> ExternalTarget {
    use objc2_foundation::{NSURL, NSURLBookmarkCreationOptions};
    use waos_cap_files::PersistRef;

    let Some(url) = NSURL::from_file_path(path) else {
        return target;
    };
    let bookmark = url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
        NSURLBookmarkCreationOptions::empty(),
        None,
        None,
    );
    match bookmark {
        Ok(data) => {
            let bytes = data.to_vec();
            target.with_persist(PersistRef::Opaque {
                scheme: IOS_BOOKMARK_SCHEME.to_owned(),
                id: path.to_string_lossy().into_owned(),
                data: bytes,
                is_directory,
            })
        }
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                "failed to create iOS security-scoped bookmark: {err}"
            );
            target
        }
    }
}

#[cfg(not(target_os = "ios"))]
pub(super) fn attach_persistent_mount(
    target: ExternalTarget,
    _path: &Path,
    _is_directory: bool,
) -> ExternalTarget {
    target
}

#[cfg(target_os = "ios")]
pub(super) fn reopen_persistent_mount(stored: &StoredMount) -> Result<ExternalTarget, String> {
    use objc2_foundation::{NSData, NSURL, NSURLBookmarkResolutionOptions};
    use waos_cap_files::PersistRef;

    let PersistRef::Opaque {
        scheme,
        data,
        is_directory,
        ..
    } = &stored.persist
    else {
        return Err("expected opaque persist ref for iOS bookmark".to_owned());
    };
    if scheme != IOS_BOOKMARK_SCHEME {
        return Err(format!("unsupported persistent mount scheme `{scheme}`"));
    }

    let ns_data = NSData::with_bytes(data);
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &ns_data,
            NSURLBookmarkResolutionOptions::empty(),
            None,
            std::ptr::null_mut(),
        )
    }
    .map_err(|err| format!("failed to resolve iOS security-scoped bookmark: {err}"))?;

    let active = unsafe { url.startAccessingSecurityScopedResource() };
    let guard = SecurityScopedGuard {
        url: url.clone(),
        active,
    };
    let path = url
        .to_file_path()
        .ok_or_else(|| "resolved iOS bookmark URL has no file path".to_owned())?;

    let target = if *is_directory {
        ExternalTarget::host_dir(&path, stored.rights.write)
    } else {
        ExternalTarget::host_file(&path, stored.rights.write)
    }
    .map_err(|err| {
        format!(
            "failed to open resolved iOS bookmark {}: {err}",
            path.display()
        )
    })?;

    Ok(target
        .with_persist(stored.persist.clone())
        .with_guard(guard))
}

#[cfg(not(target_os = "ios"))]
pub(super) fn reopen_persistent_mount(stored: &StoredMount) -> Result<ExternalTarget, String> {
    Err(format!(
        "persistent mount `{}` is not supported on macOS",
        stored.id
    ))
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
    _gpu: &Global,
    _device_id: DeviceId,
    _queue_id: QueueId,
    _texture_id: TextureId,
    _usage: TextureUsages,
) -> Result<Option<wgpu_core::SubmissionIndex>, String> {
    Ok(None)
}

pub(super) fn surface_pool_capacity(max_frame_latency: usize) -> usize {
    // Waft's Apple compositor reclaims replaced `IOSurface`s via `IOSurfaceIsInUse` on the *next*
    // `layer.present()`, so keeping `L + 2` slots ensures 1 scanout + `L` in-flight + 1 acquire
    // slot without deadlocking or ever allocating unbounded throwaway surfaces.
    max_frame_latency + 2
}

pub(super) fn present_requires_gpu_completion() -> bool {
    false
}

pub(super) fn wait_until_scheduled(gpu: &Global, queue_id: QueueId) {
    let Some(hal_queue) = (unsafe { gpu.queue_as_hal::<wgpu_core::api::Metal>(queue_id) }) else {
        return;
    };
    if let Some(cmd) = hal_queue.as_raw().commandBuffer() {
        cmd.commit();
        cmd.waitUntilScheduled();
    }
}

pub(super) fn is_hardware_buffer_busy(buffer: &Arc<dyn HardwareBuffer>) -> bool {
    let any: &dyn std::any::Any = &**buffer;
    any.downcast_ref::<SurfaceBuffer>()
        .is_some_and(|sb| sb.surface().is_in_use())
}

/// No-op: iPadOS connects each restored `UIWindowScene` at launch, so `GuestViews` reopens or
/// closes it as it arrives (`PlacementPolicy::restored_window`); macOS restores none.
pub(super) fn prune_stale_restorable_tasks(_platform: &PlatformRef) {}

pub(super) fn import_hardware_buffer_texture(
    gpu: &Global,
    device_id: DeviceId,
    buffer: &Arc<dyn HardwareBuffer>,
    spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    let any: &dyn std::any::Any = &**buffer;
    let sb = any
        .downcast_ref::<SurfaceBuffer>()
        .ok_or_else(|| "hardware buffer is not an Apple SurfaceBuffer".to_owned())?;

    let metal_format = match spec.format {
        TextureFormat::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        TextureFormat::Bgra8UnormSrgb => MTLPixelFormat::BGRA8Unorm_sRGB,
        other => return Err(format!("unsupported Apple surface format: {other:?}")),
    };

    let desc = build_metal_descriptor(spec, metal_format);
    let metal_texture = {
        let hal = unsafe { gpu.device_as_hal::<wgpu_core::api::Metal>(device_id) }
            .ok_or_else(|| "wgpu device is not backed by Metal".to_owned())?;
        hal.raw_device()
            .newTextureWithDescriptor_iosurface_plane(&desc, sb.surface(), 0)
            .ok_or_else(|| "Metal failed to wrap IOSurface in a texture".to_owned())?
    };

    // Hold the `HardwareBuffer` until `wgpu-core` finishes with the texture.
    let held_buffer = buffer.clone();
    let release: wgpu_hal::DropCallback = Box::new(move || drop(held_buffer));

    let hal_texture = unsafe {
        wgpu_hal::metal::Device::texture_from_raw(
            metal_texture,
            spec.format,
            MTLTextureType::Type2D,
            1,
            1,
            wgpu_hal::CopyExtent {
                width: spec.width,
                height: spec.height,
                depth: 1,
            },
            Some(release),
        )
    };

    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(std::borrow::Cow::Borrowed("waos-composition-surface")),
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
            wgpu_types::TextureUses::UNINITIALIZED,
            None,
        )
    };
    if let Some(err) = err {
        return Err(format!("create_texture_from_hal failed: {err:?}"));
    }
    Ok(texture_id)
}

fn build_metal_descriptor(
    spec: &SurfaceTextureSpec<'_>,
    metal_format: MTLPixelFormat,
) -> objc2::rc::Retained<MTLTextureDescriptor> {
    let mut metal_usage = MTLTextureUsage::empty();
    if spec.usage.contains(TextureUsages::RENDER_ATTACHMENT) {
        metal_usage |= MTLTextureUsage::RenderTarget;
    }
    if spec.usage.contains(TextureUsages::TEXTURE_BINDING) {
        metal_usage |= MTLTextureUsage::ShaderRead;
    }
    if spec.usage.contains(TextureUsages::STORAGE_BINDING) {
        metal_usage |= MTLTextureUsage::ShaderWrite;
    }
    if !spec.view_formats.is_empty() {
        metal_usage |= MTLTextureUsage::PixelFormatView;
    }

    let desc = MTLTextureDescriptor::new();
    desc.setTextureType(MTLTextureType::Type2D);
    desc.setPixelFormat(metal_format);
    unsafe {
        desc.setWidth(spec.width as usize);
        desc.setHeight(spec.height as usize);
    }
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(metal_usage);
    desc
}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) fn activate_application() {
    use objc2_app_kit::{NSApplication, NSApplicationActivationOptions, NSRunningApplication};
    use objc2_foundation::MainThreadMarker;

    if let Some(mtm) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    } else {
        #[allow(deprecated)]
        NSRunningApplication::currentApplication().activateWithOptions(
            NSApplicationActivationOptions::ActivateAllWindows
                | NSApplicationActivationOptions::ActivateIgnoringOtherApps,
        );
    }
}

#[cfg(not(all(target_os = "macos", not(test))))]
pub(super) fn activate_application() {}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) struct ActivityGuard(
    objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
);

#[cfg(all(target_os = "macos", not(test)))]
impl Drop for ActivityGuard {
    fn drop(&mut self) {
        // SAFETY: token was returned by `beginActivityWithOptions:reason:` and is ended once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.0) }
    }
}

#[cfg(all(target_os = "macos", not(test)))]
pub(super) fn begin_user_activity(reason: &str) -> Option<ActivityGuard> {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str(reason),
    );
    Some(ActivityGuard(token))
}

#[cfg(not(all(target_os = "macos", not(test))))]
pub(super) struct ActivityGuard;

#[cfg(not(all(target_os = "macos", not(test))))]
pub(super) fn begin_user_activity(_reason: &str) -> Option<ActivityGuard> {
    None
}
