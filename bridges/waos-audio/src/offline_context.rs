//! `offline-audio-context`: renders a Web Audio graph off the program thread into an `AudioBuffer`.

use std::sync::Arc;

use futures::executor::block_on;
use futures::stream::BoxStream;
use waos_cap_audio::web_audio_api::AudioBuffer;
use waos_cap_audio::web_audio_api::context::{
    AudioContextState, BaseAudioContext, OfflineAudioContext,
};
use wasmtime::ensure;

use crate::base_context::StateChanges;
use crate::mistakes::trapping;
use crate::{MOST_SAMPLES, off_the_program_thread};

#[derive(Clone)]
pub struct OfflineContext(Arc<OfflineParts>);

struct OfflineParts {
    context: Arc<OfflineAudioContext>,
    state_changes: StateChanges,
}

impl OfflineContext {
    pub(crate) fn new(channels: u32, length: u32, sample_rate: f32) -> wasmtime::Result<Self> {
        let samples = u64::from(channels) * u64::from(length);
        ensure!(
            samples <= MOST_SAMPLES,
            "NotSupportedError - an offline context of {channels} channels of {length} frames"
        );
        let context =
            trapping(|| OfflineAudioContext::new(channels as usize, length as usize, sample_rate))?;
        let state_changes = StateChanges::of(context.base());
        Ok(Self(Arc::new(OfflineParts {
            context: Arc::new(context),
            state_changes,
        })))
    }

    pub(crate) fn context(&self) -> &OfflineAudioContext {
        &self.0.context
    }

    pub(crate) fn length(&self) -> u32 {
        self.0.context.length() as u32
    }

    pub(crate) fn state_changes(&self) -> BoxStream<'static, AudioContextState> {
        self.0.state_changes.stream()
    }

    pub(crate) async fn render(&self) -> wasmtime::Result<AudioBuffer> {
        let context = Arc::clone(&self.0.context);
        off_the_program_thread(move || trapping(|| block_on(context.start_rendering()))).await?
    }
}

#[cfg(test)]
mod tests {
    use waos_cap_audio::web_audio_api::node::{AudioNode, AudioScheduledSourceNode};

    use super::*;

    #[tokio::test]
    async fn offline_context_renders_gain_graph_and_traps_on_double_render() {
        let context = OfflineContext::new(1, 256, 48_000.0).unwrap();
        let base = context.context();
        let mut source = base.create_constant_source();
        source.offset().set_value(0.5);
        let gain = base.create_gain();
        gain.gain().set_value(0.5);
        source.connect(&gain);
        gain.connect(&base.destination());
        source.start();
        let buffer = context.render().await.unwrap();
        assert_eq!(buffer.number_of_channels(), 1);
        assert_eq!(buffer.length(), 256);
        assert_eq!(buffer.get_channel_data(0), [0.25; 256]);
        assert!(context.render().await.is_err());
    }
}
