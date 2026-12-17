//! OS-specific platform integration isolated behind one `#[cfg]` dispatch point.
//!
//! All `unsafe` GPU/OS interop lives inside the active platform module (`apple` on macOS/iOS,
//! `android` on Android, `linux` on Linux, `windows` on Windows), keeping `host/` and `state/`
//! 100% platform-agnostic and `unsafe`-free.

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

use waft_embedder::{
    GpuId, HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, PlatformRef,
};
use waos_boot::SignedCodeLoader;
use waos_cap_files::{ExternalTarget, StoredMount};
use waos_cap_gpu::DeviceOpener;
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, TextureId};
use wgpu_types::{Backends, TextureFormat, TextureUsages};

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

/// The GPU API this OS's compositor shares memory with, which every app's device is opened on.
pub const GPU_BACKENDS: Backends = current::GPU_BACKENDS;

/// The GPU `adapter` of `instance` is on, as the system names it to its compositor; `None` where
/// the system names none (Apple's systems and Android, whose compositors take any GPU's memory).
pub fn adapter_gpu(instance: &Global, adapter: AdapterId) -> Option<GpuId> {
    current::adapter_gpu(instance, adapter)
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

/// Returns the [`HardwareBufferAllocator`] of GPU memory the compositor imports with no copy, for
/// guest composition swapchains on this OS; `None` where the compositor imports none it makes.
pub fn hardware_buffer_allocator(
    platform: &PlatformRef,
) -> Option<Arc<dyn HardwareBufferAllocator>> {
    current::hardware_buffer_allocator(platform)
}

/// Returns the [`HardwareBufferAllocator`] of shared memory the compositor maps (Wayland's
/// `wl_shm`), which a frame is read back into from a device that imports no GPU memory; `None`
/// where the compositor maps none.
pub fn shared_memory_allocator(platform: &PlatformRef) -> Option<Arc<dyn HardwareBufferAllocator>> {
    current::shared_memory_allocator(platform)
}

/// Whether `device` imports the buffers of [`hardware_buffer_allocator`]: on Linux, whether it was
/// opened with the Vulkan extensions that import a dmabuf; everywhere else, always.
pub fn device_imports_gpu_memory(gpu: &Global, device_id: DeviceId) -> bool {
    current::device_imports_gpu_memory(gpu, device_id)
}

/// Whether the compositor or another reader outside the app's device may still be reading
/// `buffer`, so that drawing into it now would show a frame half drawn. Never blocks.
pub fn has_pending_reads(buffer: &dyn HardwareBuffer) -> bool {
    current::has_pending_reads(buffer)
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

/// Acquires queue ownership of a newly imported surface texture over `buffer` before guest
/// rendering begins.
pub fn acquire_surface_texture(
    gpu: &Global,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    buffer: &Arc<dyn HardwareBuffer>,
    usage: TextureUsages,
) -> Result<(), String> {
    current::acquire_surface_texture(gpu, device_id, queue_id, texture_id, buffer, usage)
}

/// Hands a rendered surface texture over `buffer` to the OS compositor prior to `present`:
/// releases queue ownership where the compositor imports its memory, or copies its pixels out
/// where `buffer` is shared memory.
pub fn release_surface_texture(
    gpu: &Arc<Global>,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    buffer: &Arc<dyn HardwareBuffer>,
    usage: TextureUsages,
) -> Result<SurfaceRelease, String> {
    current::release_surface_texture(gpu, device_id, queue_id, texture_id, buffer, usage)
}

/// What handing a frame to the compositor submitted, and what is left to do once that GPU work
/// is done.
pub struct SurfaceRelease {
    /// The submission the frame's buffer waits for; `None` waits for all work on the device.
    pub submission: Option<wgpu_core::SubmissionIndex>,
    /// The frame's pixels to write into its shared memory once `submission` is done.
    pub readback: Option<Readback>,
}

/// A frame's pixels on their way from the GPU into the shared memory the compositor maps: the GPU
/// has copied them into a buffer it maps, and [`finish`](Readback::finish) writes them into the
/// frame's memory once that copy is done.
pub struct Readback(current::Readback);

impl Readback {
    /// Writes the pixels into the frame's memory; called once the copy's submission is done.
    pub fn finish(self) -> Result<(), String> {
        current::finish_readback(self.0)
    }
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

/// Attaches a CLI run of the GUI-subsystem `waos` binary to the console of the terminal that
/// started it, so its output shows there; started from Explorer it opens no console window.
#[cfg(target_os = "windows")]
pub fn attach_to_parent_console() {
    windows::attach_to_parent_console();
}

/// RAII token preventing OS background throttling (such as macOS App Nap) while automation keeps
/// an occluded guest view active.
pub struct ActivityGuard(#[allow(dead_code)] current::ActivityGuard);

/// Begins a user-initiated activity assertion that prevents OS throttling until the returned
/// [`ActivityGuard`] is dropped.
pub fn begin_user_activity(reason: &str) -> Option<ActivityGuard> {
    current::begin_user_activity(reason).map(ActivityGuard)
}
