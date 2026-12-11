//! Runner-agnostic WebGPU capability (`waos-cap-gpu`) backed by `wgpu-core`.
//!
//! Zero Wasmtime or WIT dependencies:
//! - `Gpu`: holds a `wgpu_core::global::Global` instance (`Gpu::host()` for Metal/Vulkan/DX12,
//!   `Gpu::simulated()` for the headless `noop` backend).
//! - `GpuHandle`: live-revocable capability handle bound at `/svc/gpu`.
//! - `GpuProvider`: `CapabilityProvider` for `"gpu"`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};
use wgpu_core::global::Global;

/// Re-exported wgpu crates so bridges and host frontends share the exact same version.
pub mod reexports {
    pub use wgpu_core;
    pub use wgpu_types;
}

/// Permission capability identifier for GPU access (`/svc/gpu`).
pub const CAP_GPU: &str = "gpu";

/// Underlying `wgpu-core` GPU instance.
pub struct Gpu {
    instance: Arc<Global>,
}

impl Gpu {
    /// Opens a native host GPU instance (Metal on Apple, Vulkan on Linux/Android, DX12 on Windows).
    pub fn host() -> Self {
        let descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
        Self {
            instance: Arc::new(Global::new("waos-host-gpu", descriptor, None)),
        }
    }

    /// Opens a deterministic headless `noop` GPU instance for tests without physical GPU hardware.
    pub fn simulated() -> Self {
        let mut descriptor = wgpu_types::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu_types::Backends::NOOP;
        descriptor.backend_options.noop.enable = true;
        Self {
            instance: Arc::new(Global::new("waos-simulated-gpu", descriptor, None)),
        }
    }

    /// Wraps an externally constructed `wgpu_core::global::Global` (e.g. shared with `waft`).
    pub fn from_global(instance: Arc<Global>) -> Self {
        Self { instance }
    }

    pub fn instance(&self) -> &Arc<Global> {
        &self.instance
    }
}

/// Live-revocable capability handle to a `Gpu`.
#[derive(Clone)]
pub struct GpuHandle {
    inner: Arc<Gpu>,
    revoke: RevokeToken,
}

impl GpuHandle {
    pub fn new(inner: Arc<Gpu>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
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
}
