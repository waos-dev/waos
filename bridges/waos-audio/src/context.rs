//! Real-time `audio-context` wrapper with safe off-thread close on last drop.

use std::sync::{Arc, Mutex};
use std::thread;

use futures::stream::BoxStream;
use waos_cap_audio::TrackedAudioContext;
use waos_cap_audio::web_audio_api::context::{AudioContext, AudioContextState, BaseAudioContext};

use crate::base_context::StateChanges;
use crate::bindings::wasdk::audio::audio::AudioError;
use crate::closed;
use crate::mistakes::failing_async;

#[derive(Clone)]
pub struct Context(Arc<ContextParts>);

struct ContextParts {
    tracked: TrackedAudioContext,
    sink_id: Mutex<String>,
    state_changes: StateChanges,
}

impl Context {
    pub(crate) fn new(tracked: TrackedAudioContext, sink_id: String) -> Self {
        let state_changes =
            StateChanges::from_watch(tracked.subscribe_state_changes(), tracked.base());
        Self(Arc::new(ContextParts {
            tracked,
            sink_id: Mutex::new(sink_id),
            state_changes,
        }))
    }

    pub(crate) fn context(&self) -> &AudioContext {
        &self.0.tracked
    }

    pub(crate) fn sink_id(&self) -> String {
        self.0
            .sink_id
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn set_sink_id(&self, sink_id: String) {
        *self.0.sink_id.lock().unwrap_or_else(|p| p.into_inner()) = sink_id;
    }

    pub(crate) fn state_changes(&self) -> BoxStream<'static, AudioContextState> {
        self.0.state_changes.stream()
    }

    pub(crate) fn shared(&self) -> Arc<AudioContext> {
        self.0.tracked.shared()
    }

    pub(crate) async fn suspend(&self) -> Result<(), AudioError> {
        if self.context().state() == AudioContextState::Closed {
            return Err(closed());
        }
        let shared = self.shared();
        failing_async(async move { shared.suspend().await })
            .await
            .map_err(AudioError::InvalidState)?;
        self.0.tracked.refresh_work_guard();
        Ok(())
    }

    pub(crate) async fn resume(&self) -> Result<(), AudioError> {
        if self.context().state() == AudioContextState::Closed {
            return Err(closed());
        }
        let shared = self.shared();
        failing_async(async move { shared.resume().await })
            .await
            .map_err(AudioError::InvalidState)?;
        self.0.tracked.refresh_work_guard();
        Ok(())
    }

    pub(crate) async fn close(&self) {
        let shared = self.shared();
        if let Err(failure) = failing_async(async move { shared.close().await }).await {
            tracing::debug!("audio context device failed while closing: {failure}");
        }
        self.0.tracked.refresh_work_guard();
    }
}

impl Drop for ContextParts {
    fn drop(&mut self) {
        let context = self.tracked.shared();
        let closing = thread::Builder::new()
            .name("waos-audio-close".into())
            .spawn(move || context.close_sync());
        if let Err(error) = closing {
            tracing::warn!("failed to spawn thread to close audio context: {error}");
        }
    }
}
