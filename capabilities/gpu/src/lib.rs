//! Runner-agnostic WebGPU capability (`waos-cap-gpu`) backed by `wgpu-core`.
//!
//! Zero Wasmtime or WIT dependencies:
//! - `Gpu`: holds a `wgpu_core::global::Global` instance (`Gpu::host()` for Metal/Vulkan/DX12,
//!   `Gpu::simulated()` for the headless `noop` backend).
//! - `GpuHandle`: live-revocable capability handle bound at `/svc/gpu` that tracks opened devices
//!   and destroys them immediately on revocation.
//! - `GpuObject` / `SurfaceTarget`: runner-agnostic GPU resource ownership and presentation target.
//! - `GpuProvider`: `CapabilityProvider` for `"gpu"`.

mod gpu_object;
mod surface;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, DeviceId, QueueId};
use wgpu_core::instance::RequestDeviceError;

pub use gpu_object::{GpuObject, GpuObjectId};
pub use surface::{SurfaceFrame, SurfaceTarget, surface_target_object};

/// Re-exported wgpu crates so bridges and host frontends share the exact same version.
pub mod reexports {
    pub use wgpu_core;
    pub use wgpu_types;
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

/// Underlying `wgpu-core` GPU instance.
pub struct Gpu {
    instance: Arc<Global>,
    device_opener: Option<Arc<dyn DeviceOpener>>,
}

impl Gpu {
    /// Opens a native host GPU instance (Metal on Apple, Vulkan on Linux/Android, DX12 on Windows).
    pub fn host() -> Self {
        let mut descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu_types::Backends::PRIMARY;
        Self {
            instance: Arc::new(Global::new("waos-host-gpu", descriptor, None)),
            device_opener: None,
        }
    }

    /// Opens a deterministic headless `noop` GPU instance for tests without physical GPU hardware.
    pub fn simulated() -> Self {
        let mut descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu_types::Backends::NOOP;
        descriptor.backend_options.noop.enable = true;
        Self {
            instance: Arc::new(Global::new("waos-simulated-gpu", descriptor, None)),
            device_opener: None,
        }
    }

    /// Wraps an externally constructed `wgpu_core::global::Global` (e.g. shared with `waft`).
    pub fn from_global(instance: Arc<Global>) -> Self {
        Self {
            instance,
            device_opener: None,
        }
    }

    /// Attaches a platform [`DeviceOpener`] used whenever a guest requests a device on this GPU.
    pub fn with_device_opener(mut self, opener: Arc<dyn DeviceOpener>) -> Self {
        self.device_opener = Some(opener);
        self
    }

    pub fn instance(&self) -> &Arc<Global> {
        &self.instance
    }

    pub fn device_opener(&self) -> Option<&Arc<dyn DeviceOpener>> {
        self.device_opener.as_ref()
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

    /// Returns the underlying `wgpu-core` `Global` unless this handle has been revoked.
    pub fn instance(&self) -> Result<&Arc<Global>, GpuError> {
        if self.revoke.is_revoked() {
            Err(GpuError::Revoked)
        } else {
            Ok(self.inner.instance())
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
}
