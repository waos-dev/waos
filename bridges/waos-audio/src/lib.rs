//! WIT bridge for `wasdk:audio/audio@1.0.0` (Web Audio API graph), gated by `/svc/audio` and
//! `/svc/microphone`.

mod base_context;
mod context;
mod decoding;
mod enumerations;
pub mod handles;
mod host;
mod microphone;
mod mistakes;
mod nodes;
mod offline_context;
mod sources;
mod stream_input;

use std::sync::Arc;

use waos_cap_audio::{AudioDeviceError, AudioHandle, CAP_AUDIO, CAP_MICROPHONE, MicrophoneHandle};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::Linker;

pub use base_context::BaseContext;
pub use context::Context;
pub use microphone::Microphone;
pub use nodes::{AnyNode, Node};
pub use offline_context::OfflineContext;
pub use sources::Source;
pub use stream_input::StreamInput;

/// Binds an `AudioHandle` playback capability at `/svc/audio`.
pub fn with_audio(env: ProcessEnv, audio: Arc<AudioHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_AUDIO), audio)
}

/// Binds a `MicrophoneHandle` capture capability at `/svc/microphone`.
pub fn with_microphone(env: ProcessEnv, microphone: Arc<MicrophoneHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_MICROPHONE), microphone)
}

/// Marker resource for the guest's `wasdk:audio/audio.audio` handle.
pub struct Audio;

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:audio-host;
            world host {
                import wasdk:audio/audio@1.0.0;
            }
        ",
        path: ["wit/wasdk-audio"],
        imports: {
            "wasdk:audio/audio.[method]base-audio-context.state-changes": store | trappable,
            default: trappable,
        },
        with: {
            "wasdk:audio/audio.audio": crate::Audio,
            "wasdk:audio/audio.audio-context-options": waos_cap_audio::web_audio_api::context::AudioContextOptions,
            "wasdk:audio/audio.audio-context": crate::Context,
            "wasdk:audio/audio.offline-audio-context": crate::OfflineContext,
            "wasdk:audio/audio.base-audio-context": crate::BaseContext,
            "wasdk:audio/audio.audio-node": crate::AnyNode,
            "wasdk:audio/audio.audio-param": waos_cap_audio::web_audio_api::AudioParam,
            "wasdk:audio/audio.audio-buffer": waos_cap_audio::web_audio_api::AudioBuffer,
            "wasdk:audio/audio.periodic-wave": waos_cap_audio::web_audio_api::PeriodicWave,
            "wasdk:audio/audio.audio-listener": waos_cap_audio::web_audio_api::AudioListener,
            "wasdk:audio/audio.audio-destination-node": crate::handles::AudioDestinationNode,
            "wasdk:audio/audio.gain-node": crate::handles::GainNode,
            "wasdk:audio/audio.oscillator-node": crate::handles::OscillatorNode,
            "wasdk:audio/audio.audio-buffer-source-node": crate::handles::AudioBufferSourceNode,
            "wasdk:audio/audio.constant-source-node": crate::handles::ConstantSourceNode,
            "wasdk:audio/audio.delay-node": crate::handles::DelayNode,
            "wasdk:audio/audio.biquad-filter-node": crate::handles::BiquadFilterNode,
            "wasdk:audio/audio.iir-filter-node": crate::handles::IirFilterNode,
            "wasdk:audio/audio.dynamics-compressor-node": crate::handles::DynamicsCompressorNode,
            "wasdk:audio/audio.convolver-node": crate::handles::ConvolverNode,
            "wasdk:audio/audio.wave-shaper-node": crate::handles::WaveShaperNode,
            "wasdk:audio/audio.stereo-panner-node": crate::handles::StereoPannerNode,
            "wasdk:audio/audio.panner-node": crate::handles::PannerNode,
            "wasdk:audio/audio.analyser-node": crate::handles::AnalyserNode,
            "wasdk:audio/audio.channel-splitter-node": crate::handles::ChannelSplitterNode,
            "wasdk:audio/audio.channel-merger-node": crate::handles::ChannelMergerNode,
            "wasdk:audio/audio.stream-input-node": crate::StreamInput,
            "wasdk:audio/audio.microphone-node": crate::Microphone,
        },
    });
}

use bindings::wasdk::audio::audio::AudioError;

pub struct AudioBridge;

impl Interface for AudioBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        host::add_to_linker(linker)
    }
}

pub(crate) fn get_audio(proc: &ProcessHandle) -> Option<Arc<AudioHandle>> {
    proc.namespace()
        .get::<AudioHandle>(&Namespace::service_path(CAP_AUDIO))
        .filter(|h| !h.is_revoked())
}

pub(crate) fn get_microphone(proc: &ProcessHandle) -> Option<Arc<MicrophoneHandle>> {
    proc.namespace()
        .get::<MicrophoneHandle>(&Namespace::service_path(CAP_MICROPHONE))
        .filter(|h| !h.is_revoked())
}

/// Runs blocking device or decoding work on Tokio's blocking pool.
pub(crate) async fn off_the_program_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> wasmtime::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| wasmtime::format_err!("audio background task ended unexpectedly: {error}"))
}

pub(crate) fn device_answer<T>(
    answer: Result<Result<T, AudioDeviceError>, String>,
) -> Result<T, AudioError> {
    match answer {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(AudioDeviceError::Denied)) => Err(AudioError::NotAllowed),
        Ok(Err(AudioDeviceError::NotFound)) => Err(AudioError::NotFound),
        Ok(Err(AudioDeviceError::NotSupported(why))) => Err(AudioError::NotSupported(why)),
        Ok(Err(AudioDeviceError::Failed(why))) | Err(why) => Err(AudioError::InvalidState(why)),
    }
}

/// Maximum samples a single audio buffer may hold (~4 GiB at f32).
pub(crate) const MOST_SAMPLES: u64 = 1 << 30;

pub(crate) fn closed() -> AudioError {
    AudioError::InvalidState("the context is closed".to_owned())
}
