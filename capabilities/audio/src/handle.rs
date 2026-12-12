//! Live-revocable capability handles for audio output and microphone capture.
//!
//! Tracks active [`TrackedAudioContext`]s and [`TrackedMediaStream`]s weakly so:
//! - Revoking `/svc/audio` or `/svc/microphone` immediately closes already-opened contexts/streams.
//! - Active playback (`AudioContextState::Running`) and live microphone capture automatically hold
//!   [`Work::AudioPlayback`] / [`Work::AudioCapture`] guards on the app's [`Lifecycle`], regardless
//!   of which runner (Wasm, native, or simulated) opened the handle.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread;

use tokio::sync::watch;
use waos_cap_lifecycle::{ActivityLease, ActivityTracker};
use waos_kernel::RevokeToken;
use web_audio_api::context::{
    AudioContext, AudioContextOptions, AudioContextState, BaseAudioContext,
};
use web_audio_api::media_streams::MediaStream;

use crate::{AudioDeviceError, AudioDevices, AudioOutput};

struct TrackedContextInner {
    context: Arc<AudioContext>,
    state_tx: watch::Sender<u64>,
    activity: Option<ActivityTracker>,
    lease: Mutex<Option<ActivityLease>>,
}

impl TrackedContextInner {
    fn sync_lease(&self, state: AudioContextState) {
        let Some(activity) = &self.activity else {
            return;
        };
        let mut lease = self.lease.lock().unwrap_or_else(|p| p.into_inner());
        match state {
            AudioContextState::Running => {
                if lease.is_none() {
                    *lease = Some(activity.acquire());
                }
            }
            AudioContextState::Suspended | AudioContextState::Closed => {
                *lease = None;
            }
        }
    }

    fn release_lease(&self) {
        *self.lease.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// An [`AudioContext`] owned by [`AudioHandle`], multiplexing `onstatechange` notifications and
/// holding an [`ActivityLease`] whenever the context is `Running`.
#[derive(Clone)]
pub struct TrackedAudioContext(Arc<TrackedContextInner>);

impl TrackedAudioContext {
    fn new(context: Arc<AudioContext>, activity: Option<ActivityTracker>) -> Self {
        let (state_tx, _) = watch::channel(0u64);
        let initial_lease = activity
            .as_ref()
            .and_then(|a| (context.state() == AudioContextState::Running).then(|| a.acquire()));
        let inner = Arc::new(TrackedContextInner {
            context: context.clone(),
            state_tx: state_tx.clone(),
            activity,
            lease: Mutex::new(initial_lease),
        });
        let weak = Arc::downgrade(&inner);
        let base = context.base().clone();
        context.base().set_onstatechange(move |_| {
            state_tx.send_modify(|rev| *rev += 1);
            if let Some(parts) = weak.upgrade() {
                parts.sync_lease(base.state());
            }
        });
        Self(inner)
    }

    /// Returns the underlying `Arc<AudioContext>`.
    pub fn shared(&self) -> Arc<AudioContext> {
        Arc::clone(&self.0.context)
    }

    /// Subscribes to coalescing state-change ticks without overwriting `onstatechange`.
    pub fn subscribe_state_changes(&self) -> watch::Receiver<u64> {
        self.0.state_tx.subscribe()
    }

    /// Re-synchronizes the playback [`ActivityLease`] with the context's current state.
    pub fn refresh_work_guard(&self) {
        self.0.sync_lease(self.0.context.state());
    }
}

impl Deref for TrackedAudioContext {
    type Target = AudioContext;

    fn deref(&self) -> &Self::Target {
        &self.0.context
    }
}

/// Capability handle bound at `/svc/audio`.
#[derive(Clone)]
pub struct AudioHandle {
    inner: Arc<dyn AudioDevices>,
    revoke: RevokeToken,
    activity: Option<ActivityTracker>,
    contexts: Arc<Mutex<Vec<Weak<TrackedContextInner>>>>,
    watcher_started: Arc<AtomicBool>,
}

impl AudioHandle {
    pub fn new(inner: Arc<dyn AudioDevices>, revoke: RevokeToken) -> Self {
        Self {
            inner,
            revoke,
            activity: None,
            contexts: Arc::new(Mutex::new(Vec::new())),
            watcher_started: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Attaches an [`ActivityTracker`] so running audio contexts hold a keep-alive assertion.
    pub fn with_activity(mut self, activity: ActivityTracker) -> Self {
        self.activity = Some(activity);
        self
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

    /// Opens a playback [`TrackedAudioContext`] tracked under this handle's revocation and
    /// lifecycle work-guard scopes.
    pub fn new_context(
        &self,
        options: AudioContextOptions,
    ) -> Result<TrackedAudioContext, AudioDeviceError> {
        self.check_live()?;
        let context = Arc::new(self.inner.new_context(options)?);
        let tracked = TrackedAudioContext::new(context, self.activity.clone());
        {
            let mut list = self.contexts.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|weak| weak.strong_count() > 0);
            list.push(Arc::downgrade(&tracked.0));
        }
        self.ensure_revoke_watcher();
        if self.revoke.is_revoked() {
            close_tracked_contexts(&self.contexts);
            return Err(AudioDeviceError::Denied);
        }
        Ok(tracked)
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

fn close_tracked_contexts(contexts: &Mutex<Vec<Weak<TrackedContextInner>>>) {
    let drained: Vec<Weak<TrackedContextInner>> = {
        let mut list = contexts.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *list)
    };
    let live: Vec<Arc<TrackedContextInner>> =
        drained.into_iter().filter_map(|w| w.upgrade()).collect();
    if live.is_empty() {
        return;
    }
    for item in &live {
        item.release_lease();
    }
    let _ = thread::Builder::new()
        .name("waos-audio-revoke".into())
        .spawn(move || {
            for item in live {
                item.context.close_sync();
            }
        });
}

struct TrackedStreamInner {
    stream: Arc<MediaStream>,
    lease: Mutex<Option<ActivityLease>>,
}

/// A live microphone [`MediaStream`] owned by [`MicrophoneHandle`], holding an [`ActivityLease`]
/// until dropped or revoked.
#[derive(Clone)]
pub struct TrackedMediaStream(Arc<TrackedStreamInner>);

impl Deref for TrackedMediaStream {
    type Target = MediaStream;

    fn deref(&self) -> &Self::Target {
        &self.0.stream
    }
}

/// Capability handle bound at `/svc/microphone`.
#[derive(Clone)]
pub struct MicrophoneHandle {
    inner: Arc<dyn AudioDevices>,
    revoke: RevokeToken,
    activity: Option<ActivityTracker>,
    streams: Arc<Mutex<Vec<Weak<TrackedStreamInner>>>>,
    watcher_started: Arc<AtomicBool>,
}

impl MicrophoneHandle {
    pub fn new(inner: Arc<dyn AudioDevices>, revoke: RevokeToken) -> Self {
        Self {
            inner,
            revoke,
            activity: None,
            streams: Arc::new(Mutex::new(Vec::new())),
            watcher_started: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Attaches an [`ActivityTracker`] so active microphone streams hold a keep-alive assertion.
    pub fn with_activity(mut self, activity: ActivityTracker) -> Self {
        self.activity = Some(activity);
        self
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    pub fn has_microphone(&self) -> bool {
        !self.revoke.is_revoked() && self.inner.has_microphone()
    }

    /// Opens a microphone [`TrackedMediaStream`] tracked under this handle's revocation and
    /// activity scopes.
    pub fn open_microphone(&self) -> Result<TrackedMediaStream, AudioDeviceError> {
        if self.revoke.is_revoked() {
            return Err(AudioDeviceError::Denied);
        }
        let stream = Arc::new(self.inner.open_microphone()?);
        let lease = self.activity.as_ref().map(ActivityTracker::acquire);
        let tracked = TrackedMediaStream(Arc::new(TrackedStreamInner {
            stream,
            lease: Mutex::new(lease),
        }));
        {
            let mut list = self.streams.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|weak| weak.strong_count() > 0);
            list.push(Arc::downgrade(&tracked.0));
        }
        self.ensure_revoke_watcher();
        if self.revoke.is_revoked() {
            close_tracked_streams(&self.streams);
            return Err(AudioDeviceError::Denied);
        }
        Ok(tracked)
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

fn close_tracked_streams(streams: &Mutex<Vec<Weak<TrackedStreamInner>>>) {
    let drained: Vec<Weak<TrackedStreamInner>> = {
        let mut list = streams.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *list)
    };
    for weak in drained {
        if let Some(item) = weak.upgrade() {
            *item.lease.lock().unwrap_or_else(|p| p.into_inner()) = None;
            for track in item.stream.get_tracks() {
                track.close();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use waos_cap_clocks::SimulatedClock;
    use waos_cap_lifecycle::{FreezePolicy, Lifecycle, Presence};
    use waos_kernel::{Kernel, RevokeGate};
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

    #[tokio::test]
    async fn audio_handle_holds_activity_lease_while_running_and_releases_on_close() {
        let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let job = kernel.root_job().create_child().unwrap();
        let lc = Lifecycle::new(clock.clone());
        lc.attach_job(job.clone());
        lc.follow_views([Presence {
            on_screen: false,
            occluded: false,
            focused: false,
        }]);
        clock.advance(Duration::from_secs(10));
        lc.apply_policy(&FreezePolicy::mobile());
        assert!(job.is_suspended());

        let handle = AudioHandle::new(Arc::new(SimulatedAudio::new()), RevokeToken::never())
            .with_activity(lc.activity());
        let ctx = handle.new_context(AudioContextOptions::default()).unwrap();
        assert!(
            !job.is_suspended(),
            "running AudioContext must keep suspended app active via ActivityLease"
        );

        ctx.close().await;
        ctx.refresh_work_guard();
        clock.advance(Duration::from_secs(10));
        lc.apply_policy(&FreezePolicy::mobile());
        assert!(
            job.is_suspended(),
            "closing AudioContext must release ActivityLease"
        );
    }
}
