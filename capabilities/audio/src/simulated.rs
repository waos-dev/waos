//! Headless `SimulatedAudio` backed by `web-audio-api`'s silent `"none"` sink for tests.

use web_audio_api::context::{AudioContext, AudioContextOptions};
use web_audio_api::media_streams::MediaStream;

use crate::{AudioDeviceError, AudioDevices, AudioOutput};

const SAMPLE_RATES: std::ops::RangeInclusive<f32> = 3_000.0..=768_000.0;

/// Silent in-process `AudioDevices` for headless unit and E2E tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct SimulatedAudio;

impl SimulatedAudio {
    pub fn new() -> Self {
        Self
    }
}

impl AudioDevices for SimulatedAudio {
    fn new_context(
        &self,
        mut options: AudioContextOptions,
    ) -> Result<AudioContext, AudioDeviceError> {
        if let Some(rate) = options.sample_rate
            && !SAMPLE_RATES.contains(&rate)
        {
            return Err(AudioDeviceError::NotSupported(format!(
                "a sample rate of {rate} Hz"
            )));
        }
        if !options.sink_id.is_empty() && options.sink_id != "none" {
            return Err(AudioDeviceError::NotFound);
        }
        options.sink_id = "none".to_owned();
        AudioContext::try_new(options).map_err(|e| AudioDeviceError::Failed(e.to_string()))
    }

    fn outputs(&self) -> Vec<AudioOutput> {
        Vec::new()
    }

    fn set_output(&self, _context: &AudioContext, sink_id: &str) -> Result<(), AudioDeviceError> {
        if sink_id.is_empty() || sink_id == "none" {
            Ok(())
        } else {
            Err(AudioDeviceError::NotFound)
        }
    }

    fn has_microphone(&self) -> bool {
        false
    }

    fn open_microphone(&self) -> Result<MediaStream, AudioDeviceError> {
        Err(AudioDeviceError::NotSupported(
            "simulated audio has no microphone".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use waos_kernel::RevokeGate;
    use web_audio_api::context::BaseAudioContext;

    use super::*;
    use crate::AudioHandle;

    #[test]
    fn simulated_audio_creates_silent_context_and_enforces_revocation() {
        let gate = RevokeGate::new();
        let handle = AudioHandle::new(Arc::new(SimulatedAudio::new()), gate.token());

        let ctx = handle.new_context(AudioContextOptions::default()).unwrap();
        assert!(ctx.sample_rate() > 0.0);
        ctx.close_sync();

        let bad_rate = AudioContextOptions {
            sample_rate: Some(1_000.0),
            ..AudioContextOptions::default()
        };
        assert!(matches!(
            handle.new_context(bad_rate),
            Err(AudioDeviceError::NotSupported(_))
        ));

        gate.revoke();
        assert!(matches!(
            handle.new_context(AudioContextOptions::default()),
            Err(AudioDeviceError::Denied)
        ));
    }
}
