//! Live-revocable capability handles for audio output and microphone capture.

use std::sync::Arc;

use waos_kernel::RevokeToken;
use web_audio_api::context::{AudioContext, AudioContextOptions};
use web_audio_api::media_streams::MediaStream;

use crate::{AudioDeviceError, AudioDevices, AudioOutput};

/// Capability handle bound at `/svc/audio`.
#[derive(Clone)]
pub struct AudioHandle {
    inner: Arc<dyn AudioDevices>,
    revoke: RevokeToken,
}

impl AudioHandle {
    pub fn new(inner: Arc<dyn AudioDevices>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    pub fn revoke_token(&self) -> RevokeToken {
        self.revoke.clone()
    }

    fn check_live(&self) -> Result<(), AudioDeviceError> {
        if self.revoke.is_revoked() {
            Err(AudioDeviceError::Denied)
        } else {
            Ok(())
        }
    }

    pub fn new_context(
        &self,
        options: AudioContextOptions,
    ) -> Result<AudioContext, AudioDeviceError> {
        self.check_live()?;
        self.inner.new_context(options)
    }

    pub fn outputs(&self) -> Result<Vec<AudioOutput>, AudioDeviceError> {
        self.check_live()?;
        Ok(self.inner.outputs())
    }

    pub fn set_output(
        &self,
        context: &AudioContext,
        sink_id: &str,
    ) -> Result<(), AudioDeviceError> {
        self.check_live()?;
        self.inner.set_output(context, sink_id)
    }
}

/// Capability handle bound at `/svc/microphone`.
#[derive(Clone)]
pub struct MicrophoneHandle {
    inner: Arc<dyn AudioDevices>,
    revoke: RevokeToken,
}

impl MicrophoneHandle {
    pub fn new(inner: Arc<dyn AudioDevices>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    pub fn has_microphone(&self) -> bool {
        !self.revoke.is_revoked() && self.inner.has_microphone()
    }

    pub fn open_microphone(&self) -> Result<MediaStream, AudioDeviceError> {
        if self.revoke.is_revoked() {
            return Err(AudioDeviceError::Denied);
        }
        self.inner.open_microphone()
    }
}
