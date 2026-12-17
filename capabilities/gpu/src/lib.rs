//! Runner-agnostic WebGPU capability (`waos-cap-gpu`) backed by `wgpu-core`.
//!
//! Zero Wasmtime or WIT dependencies:
//! - `Gpu`: holds a `wgpu_core::global::Global` instance (`Gpu::host(backends)` on the host's
//!   native API, `Gpu::simulated()` for the headless `noop` backend).
//! - `GpuHandle`: live-revocable capability handle bound at `/svc/gpu` that tracks opened devices
//!   and destroys them immediately on revocation.
//! - `GpuObject` / `SurfaceTarget`: runner-agnostic GPU resource ownership and presentation target.
//! - `GpuProvider`: `CapabilityProvider` for `"gpu"`.

mod gpu_object;
mod surface;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken, SuspendGate};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId, SurfaceId};
use wgpu_core::instance::RequestDeviceError;

pub use gpu_object::{GpuObject, GpuObjectId};
pub use surface::{SurfaceFrame, SurfaceTarget, surface_target_object};

/// Re-exported wgpu crates so bridges and host frontends share the exact same version.
pub mod reexports {
    pub use wgpu_core;
    pub use wgpu_types;
}

/// How an embedder chooses the adapter an app's `request-adapter` gives, as WebGPU and wgpu
/// leave a platform to: an embedder whose frames the system's compositor shows puts apps on the
/// GPU it shows from.
pub trait AdapterChooser: Send + Sync {
    /// The adapter of `instance` an app asking with `options` gets; none where there is none to
    /// give, which the app is answered as none.
    fn choose(
        &self,
        instance: &Global,
        options: &wgpu_types::RequestAdapterOptions<SurfaceId>,
    ) -> Option<AdapterId>;
}

/// Platform hook opening a guest's `wgpu-core` device with OS-specific backend extensions
/// (for example Vulkan `VK_ANDROID_external_memory_android_hardware_buffer` on Android).
pub trait DeviceOpener: Send + Sync {
    fn open(
        &self,
        instance: &Global,
        adapter: AdapterId,
        descriptor: &wgpu_types::DeviceDescriptor<wgpu_core::Label<'static>>,
    ) -> Result<(DeviceId, QueueId), RequestDeviceError>;
}

/// Permission capability identifier for GPU access (`/svc/gpu`).
pub const CAP_GPU: &str = "gpu";

const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Underlying `wgpu-core` GPU instance with a kernel [`SuspendGate`] blocking submissions while
/// the host is backgrounded (e.g. iOS `didEnterBackground`, where Metal kills background GPU work).
pub struct Gpu {
    instance: Arc<Global>,
    adapter_chooser: Option<Arc<dyn AdapterChooser>>,
    device_opener: Option<Arc<dyn DeviceOpener>>,
    suspend: SuspendGate,
    all_devices: Mutex<Vec<Weak<GpuObject<DeviceId>>>>,
}

impl Gpu {
    /// Opens a host GPU instance on `backends`: the API the host's compositor shares GPU memory
    /// with (Metal on Apple, Vulkan on Linux and Android, D3D12 on Windows), so no app is handed
    /// an adapter whose frames the compositor cannot show.
    pub fn host(backends: wgpu_types::Backends) -> Self {
        let mut descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = backends;
        Self::from_global(Arc::new(Global::new("waos-host-gpu", descriptor, None)))
    }

    /// Opens a deterministic headless `noop` GPU instance for tests without physical GPU hardware.
    pub fn simulated() -> Self {
        let mut descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu_types::Backends::NOOP;
        descriptor.backend_options.noop.enable = true;
        Self::from_global(Arc::new(Global::new(
            "waos-simulated-gpu",
            descriptor,
            None,
        )))
    }

    /// Wraps an externally constructed `wgpu_core::global::Global` (e.g. shared with `waft`).
    pub fn from_global(instance: Arc<Global>) -> Self {
        Self {
            instance,
            adapter_chooser: None,
            device_opener: None,
            suspend: SuspendGate::new(),
            all_devices: Mutex::new(Vec::new()),
        }
    }

    /// Attaches the platform's [`AdapterChooser`], asked whenever a guest requests an adapter on
    /// this GPU; without one, wgpu-core's `request_adapter` chooses.
    pub fn with_adapter_chooser(mut self, chooser: Arc<dyn AdapterChooser>) -> Self {
        self.adapter_chooser = Some(chooser);
        self
    }

    /// Attaches a platform [`DeviceOpener`] used whenever a guest requests a device on this GPU.
    pub fn with_device_opener(mut self, opener: Arc<dyn DeviceOpener>) -> Self {
        self.device_opener = Some(opener);
        self
    }

    pub fn instance(&self) -> &Arc<Global> {
        &self.instance
    }

    pub fn adapter_chooser(&self) -> Option<&Arc<dyn AdapterChooser>> {
        self.adapter_chooser.as_ref()
    }

    pub fn device_opener(&self) -> Option<&Arc<dyn DeviceOpener>> {
        self.device_opener.as_ref()
    }

    /// Pauses or resumes GPU submissions across all handles bound to this `Gpu`.
    pub fn set_suspended(&self, suspended: bool) {
        self.suspend.set_suspended(suspended);
    }

    /// Returns whether GPU submissions are currently suspended.
    pub fn is_suspended(&self) -> bool {
        self.suspend.is_suspended()
    }

    /// Resolves immediately if GPU submissions are allowed, or waits until resumed.
    pub fn until_allowed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        self.suspend.token().until_active()
    }

    /// Runs `submit` while holding the non-suspended read lock; returns `false` without running
    /// `submit` if GPU submissions are currently suspended.
    pub fn while_allowed(&self, submit: &mut dyn FnMut()) -> bool {
        self.suspend.token().while_active(submit)
    }

    /// Waits for all in-flight GPU work on every live tracked device to complete (bounded by
    /// `DRAIN_TIMEOUT`). Should be run off the UI main thread after `set_suspended(true)`.
    pub fn drain_all_devices(&self) {
        let live: Vec<Arc<GpuObject<DeviceId>>> = {
            let mut list = self.all_devices.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|weak| weak.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        };
        for dev in live {
            let _ = dev.instance().device_poll(
                dev.id(),
                wgpu_types::PollType::Wait {
                    submission_index: None,
                    timeout: Some(DRAIN_TIMEOUT),
                },
            );
        }
    }

    fn track_global_device(&self, device: &Arc<GpuObject<DeviceId>>) {
        let mut list = self.all_devices.lock().unwrap_or_else(|p| p.into_inner());
        list.retain(|weak| weak.strong_count() > 0);
        list.push(Arc::downgrade(device));
    }
}

/// Live-revocable capability handle to a `Gpu`.
///
/// Tracks every opened `GpuObject<DeviceId>` weakly so live revocation immediately destroys all
/// open devices belonging to this grant without leaking or retaining dropped devices.
#[derive(Clone)]
pub struct GpuHandle {
    inner: Arc<Gpu>,
    revoke: RevokeToken,
    devices: Arc<Mutex<Vec<Weak<GpuObject<DeviceId>>>>>,
    watcher_started: Arc<AtomicBool>,
}

impl GpuHandle {
    pub fn new(inner: Arc<Gpu>, revoke: RevokeToken) -> Self {
        Self {
            inner,
            revoke,
            devices: Arc::new(Mutex::new(Vec::new())),
            watcher_started: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn revoke_token(&self) -> &RevokeToken {
        &self.revoke
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    /// Resolves when GPU submissions are allowed on the underlying [`Gpu`].
    pub fn until_allowed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        self.inner.until_allowed()
    }

    /// Runs `submit` if this handle is live and the underlying [`Gpu`] is not suspended.
    pub fn while_allowed(&self, submit: &mut dyn FnMut()) -> bool {
        if self.revoke.is_revoked() {
            return false;
        }
        self.inner.while_allowed(submit)
    }

    /// Returns the underlying `wgpu-core` `Global` unless this handle has been revoked.
    pub fn instance(&self) -> Result<&Arc<Global>, GpuError> {
        if self.revoke.is_revoked() {
            Err(GpuError::Revoked)
        } else {
            Ok(self.inner.instance())
        }
    }

    /// Returns the optional platform [`AdapterChooser`] unless this handle has been revoked.
    pub fn adapter_chooser(&self) -> Result<Option<&Arc<dyn AdapterChooser>>, GpuError> {
        if self.revoke.is_revoked() {
            Err(GpuError::Revoked)
        } else {
            Ok(self.inner.adapter_chooser())
        }
    }

    /// Returns the optional platform [`DeviceOpener`] unless this handle has been revoked.
    pub fn device_opener(&self) -> Result<Option<&Arc<dyn DeviceOpener>>, GpuError> {
        if self.revoke.is_revoked() {
            Err(GpuError::Revoked)
        } else {
            Ok(self.inner.device_opener())
        }
    }

    /// Registers an opened GPU device under this grant's live revocation scope.
    ///
    /// If this handle is already revoked, the device is destroyed immediately and
    /// `Err(GpuError::Revoked)` is returned. Otherwise, revoking the grant later automatically
    /// calls `device_destroy` on every still-live tracked device.
    pub fn track_device(&self, device: &Arc<GpuObject<DeviceId>>) -> Result<(), GpuError> {
        if self.revoke.is_revoked() {
            device.instance().device_destroy(device.id());
            return Err(GpuError::Revoked);
        }
        {
            let mut list = self.devices.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|weak| weak.strong_count() > 0);
            list.push(Arc::downgrade(device));
        }
        self.inner.track_global_device(device);
        self.ensure_revoke_watcher();
        if self.revoke.is_revoked() {
            destroy_tracked_devices(&self.devices);
            return Err(GpuError::Revoked);
        }
        Ok(())
    }

    fn ensure_revoke_watcher(&self) {
        if self
            .watcher_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            self.watcher_started.store(false, Ordering::Release);
            return;
        };
        let revoke = self.revoke.clone();
        let devices = self.devices.clone();
        rt.spawn(async move {
            revoke.wait_revoked().await;
            destroy_tracked_devices(&devices);
        });
    }
}

fn destroy_tracked_devices(devices: &Mutex<Vec<Weak<GpuObject<DeviceId>>>>) {
    let drained: Vec<Weak<GpuObject<DeviceId>>> = {
        let mut list = devices.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *list)
    };
    for weak in drained {
        if let Some(dev) = weak.upgrade() {
            dev.instance().device_destroy(dev.id());
        }
    }
}

/// `CapabilityProvider` that grants a revocable `GpuHandle` at `/svc/gpu`.
pub struct GpuProvider {
    gpu: Arc<Gpu>,
}

impl GpuProvider {
    pub fn new(gpu: Arc<Gpu>) -> Self {
        Self { gpu }
    }
}

#[async_trait]
impl CapabilityProvider for GpuProvider {
    fn capability(&self) -> &str {
        CAP_GPU
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(GpuHandle::new(self.gpu.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_GPU), handle)
            .with_revoke(gate))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuError {
    Revoked,
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GpuError::Revoked => f.write_str("gpu capability revoked"),
        }
    }
}

impl std::error::Error for GpuError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_gpu_handle_respects_revocation() {
        let gpu = Arc::new(Gpu::simulated());
        let gate = RevokeGate::new();
        let handle = GpuHandle::new(gpu, gate.token());

        assert!(handle.instance().is_ok());
        gate.revoke();
        assert_eq!(handle.instance().err(), Some(GpuError::Revoked));
    }

    #[tokio::test]
    async fn revoking_gpu_handle_destroys_tracked_open_devices() {
        let gpu = Arc::new(Gpu::simulated());
        let gate = RevokeGate::new();
        let handle = GpuHandle::new(gpu.clone(), gate.token());

        let instance = handle.instance().unwrap().clone();
        let adapter = instance
            .request_adapter(
                &wgpu_types::RequestAdapterOptions::default(),
                wgpu_types::Backends::NOOP,
                None,
            )
            .unwrap();
        let (device_id, queue_id) = instance
            .adapter_request_device(
                adapter,
                &wgpu_types::DeviceDescriptor::default(),
                None,
                None,
            )
            .unwrap();
        let lost = Arc::new(AtomicBool::new(false));
        let lost_flag = lost.clone();
        instance.device_set_device_lost_closure(
            device_id,
            Box::new(move |_, _| lost_flag.store(true, Ordering::SeqCst)),
        );

        let device_obj = Arc::new(GpuObject::new(device_id, &instance));
        let _queue_obj = GpuObject::new(queue_id, &instance);
        let _adapter_obj = GpuObject::new(adapter, &instance);
        handle.track_device(&device_obj).unwrap();

        assert!(!lost.load(Ordering::SeqCst));
        gate.revoke();
        tokio::task::yield_now().await;
        // Poll the device so wgpu-core invokes the device-lost closure for the destroyed device.
        let _ = instance.device_poll(device_id, wgpu_types::PollType::Poll);
        assert!(
            lost.load(Ordering::SeqCst),
            "revoking GpuHandle should destroy open devices"
        );
    }

    #[tokio::test]
    async fn suspending_gpu_gates_submissions_and_wakes_waiters_on_resume() {
        let gpu = Arc::new(Gpu::simulated());
        let handle = GpuHandle::new(gpu.clone(), RevokeToken::never());

        let mut ran = false;
        assert!(handle.while_allowed(&mut || ran = true));
        assert!(ran);

        gpu.set_suspended(true);
        let mut ran_while_suspended = false;
        assert!(!handle.while_allowed(&mut || ran_while_suspended = true));
        assert!(!ran_while_suspended);

        let waiter = tokio::spawn(handle.until_allowed());
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        gpu.set_suspended(false);
        waiter.await.unwrap();
        gpu.drain_all_devices();
    }
}
