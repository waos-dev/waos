//! `base-audio-context`: shared graph, clock, state-change stream, and decoding for both
//! real-time `AudioContext` and `OfflineAudioContext`.

use futures::stream::{self, BoxStream, StreamExt};
use tokio::sync::watch;
use waos_cap_audio::web_audio_api::AudioBuffer;
use waos_cap_audio::web_audio_api::context::{
    AudioContextState, BaseAudioContext, ConcreteBaseAudioContext,
};

use crate::bindings::wasdk::audio::audio::AudioError;
use crate::context::Context;
use crate::decoding::decoded;
use crate::off_the_program_thread;
use crate::offline_context::OfflineContext;

#[derive(Clone)]
pub enum BaseContext {
    Playing(Context),
    Rendering(OfflineContext),
}

impl BaseContext {
    pub(crate) fn context(&self) -> &ConcreteBaseAudioContext {
        match self {
            BaseContext::Playing(context) => context.context().base(),
            BaseContext::Rendering(context) => context.context().base(),
        }
    }

    pub(crate) fn state_changes(&self) -> BoxStream<'static, AudioContextState> {
        match self {
            BaseContext::Playing(context) => context.state_changes(),
            BaseContext::Rendering(context) => context.state_changes(),
        }
    }

    pub(crate) async fn decode(
        &self,
        data: Vec<u8>,
    ) -> wasmtime::Result<Result<AudioBuffer, AudioError>> {
        let context = self.context().clone();
        off_the_program_thread(move || decoded(data, &context)).await
    }
}

pub(crate) struct StateChanges {
    changes: watch::Receiver<u64>,
    base: ConcreteBaseAudioContext,
}

impl StateChanges {
    pub(crate) fn of(base: &ConcreteBaseAudioContext) -> Self {
        let changes = watch::Sender::new(0);
        let rx = changes.subscribe();
        base.set_onstatechange(move |_| changes.send_modify(|rev| *rev += 1));
        Self {
            changes: rx,
            base: base.clone(),
        }
    }

    pub(crate) fn from_watch(
        changes: watch::Receiver<u64>,
        base: &ConcreteBaseAudioContext,
    ) -> Self {
        Self {
            changes,
            base: base.clone(),
        }
    }

    pub(crate) fn stream(&self) -> BoxStream<'static, AudioContextState> {
        let watch = StateWatch {
            changes: self.changes.clone(),
            last: self.base.state(),
            base: self.base.clone(),
        };
        stream::unfold(watch, StateWatch::next_change).boxed()
    }
}

struct StateWatch {
    changes: watch::Receiver<u64>,
    base: ConcreteBaseAudioContext,
    last: AudioContextState,
}

impl StateWatch {
    async fn next_change(mut self) -> Option<(AudioContextState, Self)> {
        loop {
            self.changes.changed().await.ok()?;
            let state = self.base.state();
            if state != self.last {
                self.last = state;
                return Some((state, self));
            }
        }
    }
}
