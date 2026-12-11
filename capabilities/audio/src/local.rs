//! Host system audio devices backed by `web-audio-api`'s cpal backend
//! (Core Audio on Apple, WASAPI on Windows, ALSA on Linux, AAudio on Android).

use std::any::Any;
use std::panic::{self, AssertUnwindSafe};

use web_audio_api::context::{AudioContext, AudioContextOptions};
use web_audio_api::media_devices::{
    self, MediaDeviceInfo, MediaDeviceInfoKind, MediaStreamConstraints,
};
use web_audio_api::media_streams::MediaStream;

use crate::calling_stack::on_a_threads_own;
use crate::{AudioDeviceError, AudioDevices, AudioOutput};

/// Web Audio spec sample rate bounds.
const SAMPLE_RATES: std::ops::RangeInclusive<f32> = 3_000.0..=768_000.0;

/// Host audio outputs and optional microphone via `cpal`.
#[derive(Clone, Copy, Debug)]
pub struct LocalAudio {
    microphone: bool,
}

impl LocalAudio {
    pub fn new() -> Self {
        Self { microphone: true }
    }

    pub fn without_microphone() -> Self {
        Self { microphone: false }
    }
}

impl Default for LocalAudio {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioDevices for LocalAudio {
    fn new_context(&self, options: AudioContextOptions) -> Result<AudioContext, AudioDeviceError> {
        if let Some(rate) = options.sample_rate
            && !SAMPLE_RATES.contains(&rate)
        {
            return Err(AudioDeviceError::NotSupported(format!(
                "a sample rate of {rate} Hz"
            )));
        }
        on_a_threads_own(|| {
            check_output(&options.sink_id)?;
            panic::catch_unwind(AssertUnwindSafe(|| AudioContext::try_new(options)))
                .map_err(|panic| AudioDeviceError::Failed(message_of(panic.as_ref())))?
                .map_err(|error| AudioDeviceError::Failed(error.to_string()))
        })
    }

    fn outputs(&self) -> Vec<AudioOutput> {
        on_a_threads_own(outputs)
    }

    fn set_output(&self, context: &AudioContext, sink_id: &str) -> Result<(), AudioDeviceError> {
        on_a_threads_own(|| {
            check_output(sink_id)?;
            panic::catch_unwind(AssertUnwindSafe(|| {
                context.set_sink_id_sync(sink_id.to_owned())
            }))
            .map_err(|panic| AudioDeviceError::Failed(message_of(panic.as_ref())))?
            .map_err(|error| AudioDeviceError::Failed(error.to_string()))
        })
    }

    fn has_microphone(&self) -> bool {
        self.microphone
    }

    fn open_microphone(&self) -> Result<MediaStream, AudioDeviceError> {
        if !self.microphone {
            return Err(AudioDeviceError::NotSupported(
                "this host does not allow microphone capture".to_owned(),
            ));
        }
        on_a_threads_own(open_default_microphone)
    }
}

fn outputs() -> Vec<AudioOutput> {
    devices(MediaDeviceInfoKind::AudioOutput)
        .map(|device| AudioOutput {
            id: device.device_id().to_owned(),
            group_id: device.group_id().map(str::to_owned),
            label: device.label().to_owned(),
        })
        .collect()
}

fn check_output(sink_id: &str) -> Result<(), AudioDeviceError> {
    if sink_id.is_empty() || outputs().iter().any(|output| output.id == sink_id) {
        Ok(())
    } else {
        Err(AudioDeviceError::NotFound)
    }
}

fn open_default_microphone() -> Result<MediaStream, AudioDeviceError> {
    if devices(MediaDeviceInfoKind::AudioInput).next().is_none() {
        return Err(AudioDeviceError::NotFound);
    }
    panic::catch_unwind(AssertUnwindSafe(|| {
        media_devices::get_user_media_sync(MediaStreamConstraints::Audio)
    }))
    .map_err(|panic| AudioDeviceError::Failed(message_of(panic.as_ref())))
}

fn devices(kind: MediaDeviceInfoKind) -> impl Iterator<Item = MediaDeviceInfo> {
    let listed = panic::catch_unwind(AssertUnwindSafe(media_devices::enumerate_devices_sync))
        .unwrap_or_default();
    listed
        .into_iter()
        .filter(move |device| device.kind() == kind)
}

fn message_of(panic: &(dyn Any + Send)) -> String {
    match panic.downcast_ref::<&str>() {
        Some(message) => (*message).to_owned(),
        None => panic
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "audio device failed to open".to_owned()),
    }
}
