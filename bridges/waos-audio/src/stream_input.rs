//! `stream-input-node`: bounded interleaved `f32` PCM queue feeding a Web Audio graph on its
//! render thread (never blocks the render thread; backpressures only the guest writer).

use std::error::Error;

use tokio::sync::mpsc::{self, error::TryRecvError};
use waos_cap_audio::web_audio_api::AudioBuffer;
use waos_cap_audio::web_audio_api::context::{AudioContext, AudioContextState, BaseAudioContext};
use waos_cap_audio::web_audio_api::media_streams::MediaStreamTrack;
use waos_cap_audio::web_audio_api::node::{AudioNode, MediaStreamTrackAudioSourceNode};
use wasmtime::ensure;

use crate::nodes::{AnyNode, Node};

/// Bounded lookahead buffered ahead of the audio render thread (100 ms).
const LATENCY: f64 = 0.1;

/// Web Audio render quantum (128 frames).
const BLOCK: usize = 128;

/// Maximum channel count supported by `web-audio-api`.
pub(crate) const MAX_CHANNELS: u32 = 32;

pub struct StreamInput {
    node: Node<MediaStreamTrackAudioSourceNode>,
    queue: mpsc::Sender<AudioBuffer>,
    channels: usize,
    sample_rate: f32,
}

pub(crate) enum WriteError {
    Closed,
}

impl StreamInput {
    pub(crate) fn new(context: &AudioContext, channels: u32) -> wasmtime::Result<Self> {
        ensure!(
            (1..=MAX_CHANNELS).contains(&channels),
            "NotSupportedError - a stream input of {channels} channels: 1 to {MAX_CHANNELS}"
        );
        let channels = channels as usize;
        let sample_rate = context.sample_rate();
        let (queue, taken) = mpsc::channel(blocks_in(LATENCY, sample_rate));
        let silence = AudioBuffer::from(vec![vec![0.0; BLOCK]; channels], sample_rate);
        let track = MediaStreamTrack::from_iter(Taken { taken, silence });
        let node = context.create_media_stream_track_source(&track);
        Ok(Self {
            node: Node::new(node),
            queue,
            channels,
            sample_rate,
        })
    }

    pub(crate) fn any(&self) -> AnyNode {
        self.node.any()
    }

    pub(crate) fn channels(&self) -> u32 {
        self.channels as u32
    }

    pub(crate) fn latency(&self) -> f64 {
        LATENCY
    }

    pub(crate) fn blocks_of(&self, samples: &[f32]) -> wasmtime::Result<Vec<AudioBuffer>> {
        ensure!(
            samples.len().is_multiple_of(self.channels),
            "IndexSizeError - {} samples are no whole number of frames of {} channels",
            samples.len(),
            self.channels
        );
        Ok(samples
            .chunks(BLOCK * self.channels)
            .map(|block| AudioBuffer::from(deinterleaved(block, self.channels), self.sample_rate))
            .collect())
    }

    pub(crate) fn writer(&self) -> Writer {
        Writer {
            queue: self.queue.clone(),
            context_closed: self
                .node
                .with(|node| node.context().state() == AudioContextState::Closed),
        }
    }
}

pub(crate) struct Writer {
    queue: mpsc::Sender<AudioBuffer>,
    context_closed: bool,
}

impl Writer {
    pub(crate) async fn write(self, blocks: Vec<AudioBuffer>) -> Result<(), WriteError> {
        if self.context_closed {
            return Err(WriteError::Closed);
        }
        for block in blocks {
            self.queue
                .send(block)
                .await
                .map_err(|_| WriteError::Closed)?;
        }
        Ok(())
    }
}

fn blocks_in(latency: f64, sample_rate: f32) -> usize {
    let frames = latency * f64::from(sample_rate);
    ((frames / BLOCK as f64).ceil() as usize).max(1)
}

fn deinterleaved(block: &[f32], channels: usize) -> Vec<Vec<f32>> {
    (0..channels)
        .map(|channel| {
            block
                .iter()
                .skip(channel)
                .step_by(channels)
                .copied()
                .collect()
        })
        .collect()
}

struct Taken {
    taken: mpsc::Receiver<AudioBuffer>,
    silence: AudioBuffer,
}

impl Iterator for Taken {
    type Item = Result<AudioBuffer, Box<dyn Error + Send + Sync>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.taken.try_recv() {
            Ok(block) => Some(Ok(block)),
            Err(TryRecvError::Empty) => Some(Ok(self.silence.clone())),
            Err(TryRecvError::Disconnected) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_input_deinterleaves_and_plays_silence_when_empty() {
        assert_eq!(blocks_in(0.1, 48_000.0), 38);
        assert_eq!(
            deinterleaved(&[1.0, -1.0, 2.0, -2.0], 2),
            [vec![1.0, 2.0], vec![-1.0, -2.0]]
        );

        let (queue, taken) = mpsc::channel(4);
        let silence = AudioBuffer::from(vec![vec![0.0; BLOCK]], 48_000.0);
        let mut taken = Taken { taken, silence };
        queue
            .try_send(AudioBuffer::from(vec![vec![0.5; 3]], 48_000.0))
            .unwrap();
        assert_eq!(taken.next().unwrap().unwrap().get_channel_data(0), [0.5; 3]);
        assert_eq!(taken.next().unwrap().unwrap().length(), BLOCK);
        drop(queue);
        assert!(taken.next().is_none());
    }
}
