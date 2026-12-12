//! Runner-agnostic Web Audio device capability (`waos-cap-audio`).
//!
//! Splits audio output (`/svc/audio`) and microphone capture (`/svc/microphone`) into separate
//! live-revocable capabilities over `web_audio_api`.

#[cfg(feature = "local")]
mod calling_stack;
mod handle;
#[cfg(feature = "local")]
mod local;
mod simulated;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_lifecycle::LifecycleRegistry;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate};
pub use web_audio_api;
use web_audio_api::context::{AudioContext, AudioContextOptions};
use web_audio_api::media_streams::MediaStream;

pub use handle::{AudioHandle, MicrophoneHandle, TrackedAudioContext, TrackedMediaStream};
#[cfg(feature = "local")]
pub use local::LocalAudio;
pub use simulated::SimulatedAudio;

/// Permission capability identifier for audio playback (`/svc/audio`).
pub const CAP_AUDIO: &str = "audio";

/// Permission capability identifier for microphone capture (`/svc/microphone`).
pub const CAP_MICROPHONE: &str = "microphone";

/// An audio output device exposed by the host platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutput {
    pub id: String,
    pub group_id: Option<String>,
    pub label: String,
}

/// Why an audio device could not be opened or configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioDeviceError {
    /// Permission was not granted or was revoked.
    Denied,
    /// No such device, or none available.
    NotFound,
    /// Unsupported option or platform capability.
    NotSupported(String),
    /// Device or audio backend failure.
    Failed(String),
}

impl fmt::Display for AudioDeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioDeviceError::Denied => f.write_str("audio access denied"),
            AudioDeviceError::NotFound => f.write_str("no such audio device"),
            AudioDeviceError::NotSupported(why) => write!(f, "not supported: {why}"),
            AudioDeviceError::Failed(why) => write!(f, "audio device failed: {why}"),
        }
    }
}

impl std::error::Error for AudioDeviceError {}

/// Sound devices available to a WaOS runtime (host OS via `LocalAudio` or `SimulatedAudio`).
pub trait AudioDevices: Send + Sync + 'static {
    fn new_context(&self, options: AudioContextOptions) -> Result<AudioContext, AudioDeviceError>;
    fn outputs(&self) -> Vec<AudioOutput>;
    fn set_output(&self, context: &AudioContext, sink_id: &str) -> Result<(), AudioDeviceError>;
    fn has_microphone(&self) -> bool;
    fn open_microphone(&self) -> Result<MediaStream, AudioDeviceError>;
}

/// `CapabilityProvider` granting playback access at `/svc/audio`.
pub struct AudioProvider {
    devices: Arc<dyn AudioDevices>,
    lifecycle_registry: Option<Arc<LifecycleRegistry>>,
}

impl AudioProvider {
    pub fn new(devices: Arc<dyn AudioDevices>) -> Self {
        Self {
            devices,
            lifecycle_registry: None,
        }
    }

    pub fn with_lifecycle_registry(mut self, registry: Arc<LifecycleRegistry>) -> Self {
        self.lifecycle_registry = Some(registry);
        self
    }
}

#[async_trait]
impl CapabilityProvider for AudioProvider {
    fn capability(&self) -> &str {
        CAP_AUDIO
    }

    async fn grant(
        &self,
        requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let mut handle = AudioHandle::new(self.devices.clone(), gate.token());
        if let Some(registry) = &self.lifecycle_registry {
            handle = handle.with_activity(registry.get_or_create(requester).activity());
        }
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_AUDIO), Arc::new(handle))
            .with_revoke(gate))
    }
}

/// `CapabilityProvider` granting microphone capture access at `/svc/microphone`.
pub struct MicrophoneProvider {
    devices: Arc<dyn AudioDevices>,
    lifecycle_registry: Option<Arc<LifecycleRegistry>>,
}

impl MicrophoneProvider {
    pub fn new(devices: Arc<dyn AudioDevices>) -> Self {
        Self {
            devices,
            lifecycle_registry: None,
        }
    }

    pub fn with_lifecycle_registry(mut self, registry: Arc<LifecycleRegistry>) -> Self {
        self.lifecycle_registry = Some(registry);
        self
    }
}

#[async_trait]
impl CapabilityProvider for MicrophoneProvider {
    fn capability(&self) -> &str {
        CAP_MICROPHONE
    }

    async fn grant(
        &self,
        requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let mut handle = MicrophoneHandle::new(self.devices.clone(), gate.token());
        if let Some(registry) = &self.lifecycle_registry {
            handle = handle.with_activity(registry.get_or_create(requester).activity());
        }
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_MICROPHONE), Arc::new(handle))
            .with_revoke(gate))
    }
}
