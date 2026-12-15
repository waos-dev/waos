//! OS-specific platform integration isolated behind one `#[cfg]` dispatch point.
//!
//! All `unsafe` GPU/OS interop lives inside the active platform module (`apple` on macOS/iOS,
//! `android` on Android, future `linux` / `windows` modules beside them), keeping `host/` and
//! `state/` 100% platform-agnostic and `unsafe`-free.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
mod ios_signing;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
)))]
mod unsupported;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "android")]
use android as current;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use apple as current;
#[cfg(target_os = "linux")]
use linux as current;
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
)))]
use unsupported as current;
#[cfg(target_os = "windows")]
use windows as current;

use std::path::Path;
use std::sync::Arc;

use waft_embedder::{HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef};
use waos_boot::SignedCodeLoader;
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{DeviceId, QueueId, TextureId};
use wgpu_types::{TextureFormat, TextureUsages};

use crate::logic::ios_signing::{SigningCertInfo, SigningStatus};

/// Platform controller for on-device signed native code execution (physical iOS devices).
pub trait NativeSigningController: Send + Sync {
    fn status(&self) -> SigningStatus;
    fn install_certificate(
        &self,
        p12_bytes: &[u8],
        password: &str,
    ) -> Result<SigningCertInfo, String>;
    fn remove_certificate(&self) -> Result<(), String>;
    fn code_loader(self: Arc<Self>) -> Arc<dyn SignedCodeLoader>;
}

/// Returns the on-device native signing controller on physical iOS devices, or `None` elsewhere.
pub fn native_signing_controller() -> Option<Arc<dyn NativeSigningController>> {
    #[cfg(all(target_os = "ios", not(target_abi = "sim")))]
    {
        Some(ios_signing::IosSignedCodeLoader::new())
    }
    #[cfg(not(all(target_os = "ios", not(target_abi = "sim"))))]
    {
        None
    }
}

/// Parameters describing the `wgpu-core` texture to import over a [`HardwareBuffer`].
pub struct SurfaceTextureSpec<'a> {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub usage: TextureUsages,
    pub view_formats: &'a [TextureFormat],
}

/// Initializes OS-native logging (for example Android `logcat`).
pub fn init_logging() {
    current::init_logging();
}

/// Hardware buffer pixel format allocated for guest swapchains on this OS.
pub fn surface_hardware_buffer_format() -> HardwareBufferFormat {
    current::surface_hardware_buffer_format()
}

/// Supported `wgpu` surface texture formats on this OS.
pub fn surface_texture_formats() -> &'static [TextureFormat] {
    current::surface_texture_formats()
}

/// Optional platform [`DeviceOpener`] adding OS-specific backend extensions to guest GPU devices.
pub fn gpu_device_opener() -> Option<Arc<dyn DeviceOpener>> {
    current::gpu_device_opener()
}

/// Returns the [`HardwareBufferAllocator`] used for guest composition swapchains on this OS.
pub fn hardware_buffer_allocator(
    platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    current::hardware_buffer_allocator(platform)
}

/// Attaches platform-specific persistent authorization (e.g. an iOS security-scoped bookmark) to
/// a picked host-path [`ExternalTarget`] so it can be reopened across app restarts.
pub fn attach_persistent_mount(
    target: ExternalTarget,
    path: &Path,
    is_directory: bool,
) -> ExternalTarget {
    current::attach_persistent_mount(target, path, is_directory)
}

/// Reopens a persisted [`waos_cap_files::PersistRef::Opaque`] mount created by this OS.
pub fn reopen_persistent_mount(stored: &StoredMount) -> Result<ExternalTarget, String> {
    current::reopen_persistent_mount(stored)
}

/// Removes stale non-primary task cards left over from an earlier process run (Android Recents).
pub fn prune_stale_restorable_tasks(platform: &PlatformRef) {
    current::prune_stale_restorable_tasks(platform);
}

/// Imports `buffer` onto `device_id` as a zero-copy `wgpu-core` texture whose drop callback holds
/// `buffer` alive until the GPU finishes with it.
pub fn import_hardware_buffer_texture(
    gpu: &Global,
    device_id: DeviceId,
    buffer: &Arc<dyn HardwareBuffer>,
    spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    current::import_hardware_buffer_texture(gpu, device_id, buffer, spec)
}

/// Acquires queue ownership of a newly imported surface texture before guest rendering begins.
pub fn acquire_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    usage: TextureUsages,
) -> Result<(), String> {
    current::acquire_surface_texture(gpu, device_id, queue_id, texture_id, usage)
}

/// Releases queue ownership of a rendered surface texture to the OS compositor prior to `present`.
pub fn release_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    usage: TextureUsages,
) -> Result<Option<wgpu_core::SubmissionIndex>, String> {
    current::release_surface_texture(gpu, device_id, queue_id, texture_id, usage)
}

/// Runs `work` in an autorelease pool where the OS has them (Apple's `@autoreleasepool`), so
/// Objective-C objects it autoreleases on a thread of WaOS's own go when it returns, not when the
/// thread ends.
pub fn autoreleasepool<R>(work: impl FnOnce() -> R) -> R {
    current::autoreleasepool(work)
}

/// Brings the WaOS host application to the foreground on desktop OSes where bare CLI launches
/// otherwise start behind the invoking terminal (macOS `NSApplication`).
pub fn activate_application() {
    current::activate_application();
}

/// RAII token preventing OS background throttling (such as macOS App Nap) while automation keeps
/// an occluded guest view active.
pub struct ActivityGuard(#[allow(dead_code)] current::ActivityGuard);

/// Begins a user-initiated activity assertion that prevents OS throttling until the returned
/// [`ActivityGuard`] is dropped.
pub fn begin_user_activity(reason: &str) -> Option<ActivityGuard> {
    current::begin_user_activity(reason).map(ActivityGuard)
}
