//! Live-revocable capability handles for audio output and microphone capture.
//!
//! Tracks active `AudioContext`s and `MediaStream`s weakly so revoking `/svc/audio` or
//! `/svc/microphone` immediately closes already-opened playback contexts and microphone streams.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread;

use waos_kernel::RevokeToken;
use web_audio_api::context::{AudioContext, AudioContextOptions};
use web_audio_api::media_streams::MediaStream;

use crate::{AudioDeviceError, AudioDevices, AudioOutput};

/// Capability handle bound at `/svc/audio`.
#[derive(Clone)]
pub struct AudioHandle {
    inner: Arc<dyn AudioDevices>,
    revoke: RevokeToken,
    contexts: Arc<Mutex<Vec<Weak<AudioContext>>>>,
    watcher_started: Arc<AtomicBool>,
}

impl AudioHandle {
    pub fn new(inner: Arc<dyn AudioDevices>, revoke: RevokeToken) -> Self {
        Self {
            inner,
            revoke,
            contexts: Arc::new(Mutex::new(Vec::new())),
            watcher_started: Arc::new(AtomicBool::new(false)),
        }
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

    /// Opens a playback [`AudioContext`] tracked under this handle's revocation scope.
    pub fn new_context(
        &self,
        options: AudioContextOptions,
    ) -> Result<Arc<AudioContext>, AudioDeviceError> {
        self.check_live()?;
        let context = Arc::new(self.inner.new_context(options)?);
        {
            let mut list = self.contexts.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|weak| weak.strong_count() > 0);
            list.push(Arc::downgrade(&context));
        }
        self.ensure_revoke_watcher();
        if self.revoke.is_revoked() {
            close_tracked_contexts(&self.contexts);
            return Err(AudioDeviceError::Denied);
        }
        Ok(context)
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

    fn ensure_revoke_watcher(&self) {
        if self
            .watcher_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            self.watcher_started.store(false, Ordering::Release);
            return;
        };
        let revoke = self.revoke.clone();
        let contexts = self.contexts.clone();
        rt.spawn(async move {
            revoke.wait_revoked().await;
            close_tracked_contexts(&contexts);
        });
    }
}

fn close_tracked_contexts(contexts: &Mutex<Vec<Weak<AudioContext>>>) {
    let drained: Vec<Weak<AudioContext>> = {
        let mut list = contexts.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *list)
    };
    let live: Vec<Arc<AudioContext>> = drained.into_iter().filter_map(|w| w.upgrade()).collect();
    if live.is_empty() {
        return;
    }
    let _ = thread::Builder::new()
        .name("waos-audio-revoke".into())
        .spawn(move || {
            for ctx in live {
                ctx.close_sync();
            }
        });
}

/// Capability handle bound at `/svc/microphone`.
#[derive(Clone)]
pub struct MicrophoneHandle {
    inner: Arc<dyn AudioDevices>,
    revoke: RevokeToken,
    streams: Arc<Mutex<Vec<Weak<MediaStream>>>>,
    watcher_started: Arc<AtomicBool>,
}

impl MicrophoneHandle {
    pub fn new(inner: Arc<dyn AudioDevices>, revoke: RevokeToken) -> Self {
        Self {
            inner,
            revoke,
            streams: Arc::new(Mutex::new(Vec::new())),
            watcher_started: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    pub fn has_microphone(&self) -> bool {
        !self.revoke.is_revoked() && self.inner.has_microphone()
    }

    /// Opens a microphone [`MediaStream`] tracked under this handle's revocation scope.
    pub fn open_microphone(&self) -> Result<Arc<MediaStream>, AudioDeviceError> {
        if self.revoke.is_revoked() {
            return Err(AudioDeviceError::Denied);
        }
        let stream = Arc::new(self.inner.open_microphone()?);
        {
            let mut list = self.streams.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|weak| weak.strong_count() > 0);
            list.push(Arc::downgrade(&stream));
        }
        self.ensure_revoke_watcher();
        if self.revoke.is_revoked() {
            close_tracked_streams(&self.streams);
            return Err(AudioDeviceError::Denied);
        }
        Ok(stream)
    }

    fn ensure_revoke_watcher(&self) {
        if self
            .watcher_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            self.watcher_started.store(false, Ordering::Release);
            return;
        };
        let revoke = self.revoke.clone();
        let streams = self.streams.clone();
        rt.spawn(async move {
            revoke.wait_revoked().await;
            close_tracked_streams(&streams);
        });
    }
}

fn close_tracked_streams(streams: &Mutex<Vec<Weak<MediaStream>>>) {
    let drained: Vec<Weak<MediaStream>> = {
        let mut list = streams.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *list)
    };
    for weak in drained {
        if let Some(stream) = weak.upgrade() {
            for track in stream.get_tracks() {
                track.close();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use waos_kernel::RevokeGate;
    use web_audio_api::context::{AudioContextState, BaseAudioContext};

    use super::*;
    use crate::SimulatedAudio;

    #[tokio::test]
    async fn revoking_audio_handle_closes_open_contexts() {
        let gate = RevokeGate::new();
        let handle = AudioHandle::new(Arc::new(SimulatedAudio::new()), gate.token());

        let ctx = handle.new_context(AudioContextOptions::default()).unwrap();
        assert_ne!(ctx.state(), AudioContextState::Closed);

        gate.revoke();
        // Wait briefly for the off-thread `close_sync()` spawned by the revocation watcher.
        for _ in 0..50 {
            if ctx.state() == AudioContextState::Closed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(ctx.state(), AudioContextState::Closed);
        assert_eq!(
            handle.new_context(AudioContextOptions::default()).err(),
            Some(AudioDeviceError::Denied)
        );
    }
}
