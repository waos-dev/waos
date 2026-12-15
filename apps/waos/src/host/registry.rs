//! Authoritative `Send + Sync` view registry and per-view frame scheduler.
//!
//! Separates logical WaOS guest view identity (`waos_cap_views::ViewId`, minted sequentially here
//! rather than borrowing `waft_embedder::ViewId` or synthesizing `1 << 62` IDs) from main-thread
//! placement (Desktop OS windows, embedded Deck tabs, or Android Recents tasks).
//!
//! Each live [`ViewRecord`] owns its [`FrameScheduler`], [`InputRouter`], [`ViewEventSender`],
//! [`CompositionLayer`], and optional [`CompositionSurfaceTarget`] in a one-way ownership graph
//! with no late setters or cyclic callbacks.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use waft_embedder::{CompositionLayer, ScreenId as WaftScreenId, VsyncObserver, VsyncWaiter};
use waos_cap_clocks::{HostClock, MonotonicClock};
use waos_cap_views::{
    ManagedWindow, ViewEvent, ViewEventReceiver, ViewEventSender, ViewId, ViewMetrics,
    view_event_channel,
};

use super::input::{InputClocks, InputRouter, PointerIdAllocator};
use super::surface::CompositionSurfaceTarget;

/// Fallback main-thread frame ticker used only on headless/test platforms that expose no
/// [`VsyncWaiter`].
pub type FallbackFrameTicker = Arc<dyn Fn(FrameScheduler) + Send + Sync>;

/// Maximum number of frames in flight between presentation and compositor handover (matching
/// Flutter's `FramePipeline(2)`). Vsync delivery pauses while this limit is reached so slow GPU
/// workloads pace the app instead of queueing unbounded frames.
pub(super) const MAX_FRAMES_IN_FLIGHT: usize = 2;

/// Orthogonal CDP-style emulation overrides active on one guest view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewEmulation {
    pub ignore_physical_input: bool,
    pub focus_override: Option<bool>,
    pub in_sight_override: Option<bool>,
}

/// Partial update applied to a view's [`ViewEmulation`] overrides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmulationPatch {
    pub ignore_physical_input: Option<bool>,
    pub focus_override: Option<Option<bool>>,
    pub in_sight_override: Option<Option<bool>>,
}

impl EmulationPatch {
    pub const fn clear() -> Self {
        Self {
            ignore_physical_input: Some(false),
            focus_override: Some(None),
            in_sight_override: Some(None),
        }
    }

    pub const fn from_state(emulation: ViewEmulation) -> Self {
        Self {
            ignore_physical_input: Some(emulation.ignore_physical_input),
            focus_override: Some(emulation.focus_override),
            in_sight_override: Some(emulation.in_sight_override),
        }
    }
}

/// Read-only point-in-time diagnostic snapshot of one live guest view.
#[derive(Clone, Debug)]
pub struct ViewSnapshot {
    pub view_id: ViewId,
    pub app_id: String,
    pub title: String,
    pub focused: bool,
    pub in_sight: bool,
    pub emulation: ViewEmulation,
    pub metrics: ViewMetrics,
    pub queued_input: usize,
    pub pending_frame: bool,
    /// Frames the view's surface handed to the compositor.
    pub presented_frames: u64,
    /// Times the app asked the view's surface for a frame and got none.
    pub skipped_acquires: u64,
}

/// Keeps frame demand until a visible, running view with room for another frame in flight
/// receives a tick.
#[derive(Clone)]
pub struct FrameScheduler(Arc<SchedulerCore>);

/// Guard for a presented frame in flight; dropping it releases the slot and re-arms vsync if a
/// frame is wanted.
pub struct FrameInFlight(Weak<SchedulerCore>);

struct SchedulerCore {
    state: Mutex<SchedulerState>,
    events_tx: ViewEventSender,
    clock: Arc<HostClock>,
    vsync_waiter: Option<Arc<dyn VsyncWaiter>>,
    fallback_ticker: Option<FallbackFrameTicker>,
}

struct SchedulerState {
    wants_frame: bool,
    physical_in_sight: bool,
    in_sight_override: Option<bool>,
    host_suspended: bool,
    screen_id: Option<WaftScreenId>,
    closed: bool,
    frames_in_flight: usize,
}

impl SchedulerState {
    fn effective_in_sight(&self) -> bool {
        self.in_sight_override.unwrap_or(self.physical_in_sight)
    }

    fn can_deliver(&self) -> bool {
        !self.closed
            && self.wants_frame
            && self.effective_in_sight()
            && !self.host_suspended
            && self.frames_in_flight < MAX_FRAMES_IN_FLIGHT
    }
}

impl SchedulerCore {
    fn lock_state(&self) -> MutexGuard<'_, SchedulerState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn deliver_tick(&self, timestamp_ns: u64) {
        let mut state = self.lock_state();
        if !state.can_deliver() {
            return;
        }
        state.wants_frame = false;
        let _ = self.events_tx.send(ViewEvent::Frame { timestamp_ns });
    }
}

impl VsyncObserver for SchedulerCore {
    fn vsync(&self, at: web_time::Instant, display_time: web_time::Instant) {
        let lead = display_time.saturating_duration_since(at);
        let target_ns = self
            .clock
            .now_nanos()
            .saturating_add(lead.as_nanos().min(u128::from(u64::MAX)) as u64);
        self.deliver_tick(target_ns);
    }
}

impl FrameScheduler {
    pub fn new(
        events_tx: ViewEventSender,
        clock: Arc<HostClock>,
        vsync_waiter: Option<Arc<dyn VsyncWaiter>>,
        fallback_ticker: Option<FallbackFrameTicker>,
        initial_in_sight: bool,
        initial_screen: Option<WaftScreenId>,
    ) -> Self {
        Self(Arc::new(SchedulerCore {
            state: Mutex::new(SchedulerState {
                wants_frame: false,
                physical_in_sight: initial_in_sight,
                in_sight_override: None,
                host_suspended: false,
                screen_id: initial_screen,
                closed: false,
                frames_in_flight: 0,
            }),
            events_tx,
            clock,
            vsync_waiter,
            fallback_ticker,
        }))
    }

    /// Records idempotent level-triggered demand for a frame opportunity.
    ///
    /// If an unread `ViewEvent::Frame` is already waiting in the view's queue, it will wake the
    /// guest after the current invalidation, so no duplicate vsync is armed.
    pub fn request_frame(&self) {
        self.update_and_arm(|state| state.wants_frame = true);
    }

    /// Pushes authoritative visibility, host suspension, and screen assignment from the placement
    /// controller, re-evaluating vsync eligibility immediately.
    pub fn set_visibility(
        &self,
        in_sight: bool,
        host_suspended: bool,
        screen_id: Option<WaftScreenId>,
    ) {
        self.update_and_arm(|state| {
            state.physical_in_sight = in_sight;
            state.host_suspended = host_suspended;
            state.screen_id = screen_id.or(state.screen_id);
        });
    }

    /// Overrides the visibility gate (`None` follows host occlusion/minimization; `Some(true)`
    /// keeps vsync ticks flowing even while occluded), re-evaluating vsync eligibility immediately.
    pub fn set_in_sight_override(&self, override_in_sight: Option<bool>) {
        self.update_and_arm(|state| state.in_sight_override = override_in_sight);
    }

    pub fn in_sight_override(&self) -> Option<bool> {
        self.0.lock_state().in_sight_override
    }

    /// Stops delivery even if a tick is already on its way.
    pub fn close(&self) {
        let mut st = self.0.lock_state();
        st.closed = true;
        st.wants_frame = false;
    }

    pub fn is_in_sight(&self) -> bool {
        self.0.lock_state().effective_in_sight()
    }

    /// Tracks a presented frame as in flight until the returned guard is dropped.
    pub fn begin_frame(&self) -> FrameInFlight {
        self.0.lock_state().frames_in_flight += 1;
        FrameInFlight(Arc::downgrade(&self.0))
    }

    /// Fires one frame delivery using the current clock (fallback ticker on headless hosts).
    pub fn fire_fallback_tick(&self) {
        self.0.deliver_tick(self.0.clock.now_nanos());
    }

    fn update_and_arm(&self, update: impl FnOnce(&mut SchedulerState)) {
        let screen = {
            let mut state = self.0.lock_state();
            update(&mut state);
            if state.wants_frame && self.0.events_tx.has_pending_frame() {
                state.wants_frame = false;
            }
            if !state.can_deliver() {
                return;
            }
            state.screen_id
        };

        // Waft coalesces waits for the same observer, but may drop a wait on disconnect.
        // Register again on every eligible update, outside the scheduler lock.
        if let (Some(waiter), Some(screen)) = (&self.0.vsync_waiter, screen) {
            let observer = Arc::downgrade(&self.0);
            waiter.next_vsync(screen, observer);
        } else if let Some(ticker) = &self.0.fallback_ticker {
            ticker(self.clone());
        }
    }
}

impl Drop for FrameInFlight {
    fn drop(&mut self) {
        if let Some(core) = self.0.upgrade() {
            FrameScheduler(core).update_and_arm(|state| state.frames_in_flight -= 1);
        }
    }
}

/// Startup inputs for constructing one [`ViewRecord`].
pub struct ViewRecordSpec {
    pub id: ViewId,
    pub app_id: String,
    pub title: String,
    pub focused: bool,
    pub in_sight: bool,
    pub layer: Arc<dyn CompositionLayer>,
    pub surface: Option<Arc<CompositionSurfaceTarget>>,
    pub metrics: Arc<Mutex<ViewMetrics>>,
    pub clock: Arc<HostClock>,
    pub input_clocks: Arc<InputClocks>,
    pub pointer_ids: Arc<PointerIdAllocator>,
    pub vsync_waiter: Option<Arc<dyn VsyncWaiter>>,
    pub fallback_ticker: Option<FallbackFrameTicker>,
    pub initial_screen: Option<WaftScreenId>,
}

/// Authoritative `Send + Sync` runtime record for one live guest view.
pub struct ViewRecord {
    pub id: ViewId,
    pub app_id: String,
    pub layer: Arc<dyn CompositionLayer>,
    pub surface: Option<Arc<CompositionSurfaceTarget>>,
    pub events_tx: ViewEventSender,
    pub events_taken: Arc<AtomicBool>,
    pub input: Arc<InputRouter>,
    pub metrics: Arc<Mutex<ViewMetrics>>,
    pub frame_scheduler: FrameScheduler,
    title: Mutex<String>,
}

impl ViewRecord {
    pub fn new(spec: ViewRecordSpec) -> (Arc<Self>, ViewEventReceiver) {
        let (events_tx, events_rx) = view_event_channel();
        let frame_scheduler = FrameScheduler::new(
            events_tx.clone(),
            spec.clock,
            spec.vsync_waiter,
            spec.fallback_ticker,
            spec.in_sight,
            spec.initial_screen,
        );
        let events_taken = Arc::new(AtomicBool::new(false));
        let input = Arc::new(InputRouter::with_initial_focus(
            events_tx.clone(),
            events_taken.clone(),
            spec.input_clocks,
            spec.pointer_ids,
            spec.focused,
        ));
        let record = Arc::new(Self {
            id: spec.id,
            app_id: spec.app_id,
            layer: spec.layer,
            surface: spec.surface,
            events_tx,
            events_taken,
            input,
            metrics: spec.metrics,
            frame_scheduler,
            title: Mutex::new(spec.title),
        });
        (record, events_rx)
    }

    pub fn title(&self) -> String {
        self.title.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set_title(&self, title: String) {
        *self.title.lock().unwrap_or_else(|p| p.into_inner()) = title;
    }

    pub fn is_focused(&self) -> bool {
        self.input.is_focused()
    }

    pub fn set_focused(&self, focused: bool) {
        self.input.set_physical_focused(focused);
    }

    pub fn emulation(&self) -> ViewEmulation {
        ViewEmulation {
            ignore_physical_input: self.input.ignore_physical_input(),
            focus_override: self.input.focus_override(),
            in_sight_override: self.frame_scheduler.in_sight_override(),
        }
    }

    /// Applies a partial [`EmulationPatch`] to this view's input router, frame scheduler, and GPU
    /// surface occlusion state, returning the resulting [`ViewEmulation`].
    pub fn apply_emulation(&self, patch: EmulationPatch, host_suspended: bool) -> ViewEmulation {
        if let Some(ignore) = patch.ignore_physical_input {
            self.input.set_ignore_physical_input(ignore);
        }
        if let Some(focus) = patch.focus_override {
            self.input.set_focus_override(focus);
        }
        if let Some(in_sight) = patch.in_sight_override {
            self.frame_scheduler.set_in_sight_override(in_sight);
            if let Some(surface) = &self.surface {
                surface.set_occluded(!self.frame_scheduler.is_in_sight() || host_suspended);
            }
        }
        self.emulation()
    }

    pub fn set_visibility(
        &self,
        in_sight: bool,
        host_suspended: bool,
        screen_id: Option<WaftScreenId>,
    ) {
        self.frame_scheduler
            .set_visibility(in_sight, host_suspended, screen_id);
        if let Some(surface) = &self.surface {
            surface.set_occluded(!self.frame_scheduler.is_in_sight() || host_suspended);
        }
    }

    pub fn snapshot(&self) -> ViewSnapshot {
        ViewSnapshot {
            view_id: self.id,
            app_id: self.app_id.clone(),
            title: self.title(),
            focused: self.is_focused(),
            in_sight: self.frame_scheduler.is_in_sight(),
            emulation: self.emulation(),
            metrics: *self.metrics.lock().unwrap_or_else(|p| p.into_inner()),
            queued_input: self.events_tx.queued_len(),
            pending_frame: self.events_tx.has_pending_frame(),
            presented_frames: self
                .surface
                .as_ref()
                .map_or(0, |surface| surface.presented_frames()),
            skipped_acquires: self
                .surface
                .as_ref()
                .map_or(0, |surface| surface.skipped_acquires()),
        }
    }
}

/// Authoritative `Send + Sync` registry minting logical WaOS [`ViewId`]s and indexing live
/// [`ViewRecord`]s across all placement modes (Desktop windows, Deck tabs, Android tasks).
pub struct ViewRegistry {
    next_id: AtomicU64,
    views: Mutex<HashMap<ViewId, Arc<ViewRecord>>>,
}

impl Default for ViewRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewRegistry {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            views: Mutex::new(HashMap::new()),
        }
    }

    pub fn mint_id(&self) -> ViewId {
        ViewId::new(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    pub fn register(&self, record: Arc<ViewRecord>) {
        let mut views = self.views.lock().unwrap_or_else(|p| p.into_inner());
        if record.is_focused() {
            for existing in views.values() {
                existing.set_focused(false);
            }
        }
        views.insert(record.id, record);
    }

    pub fn remove(&self, id: ViewId) -> Option<Arc<ViewRecord>> {
        let removed = self
            .views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        if let Some(ref record) = removed {
            record.input.detach();
            record.frame_scheduler.close();
            record.events_tx.close();
        }
        removed
    }

    pub fn get(&self, id: ViewId) -> Option<Arc<ViewRecord>> {
        self.views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .cloned()
    }

    pub fn by_app(&self, app_id: &str) -> Vec<Arc<ViewRecord>> {
        let mut out: Vec<Arc<ViewRecord>> = self
            .views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|r| r.app_id == app_id)
            .cloned()
            .collect();
        out.sort_by_key(|r| r.id.raw());
        out
    }

    pub fn snapshots(&self) -> Vec<ViewSnapshot> {
        let mut list: Vec<ViewSnapshot> = self
            .views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .map(|r| r.snapshot())
            .collect();
        list.sort_by_key(|s| s.view_id.raw());
        list
    }

    pub fn set_title(&self, id: ViewId, title: String) {
        if let Some(record) = self.get(id) {
            record.set_title(title);
        }
    }

    pub fn set_focus(&self, id: ViewId, focused: bool) {
        let views = self.views.lock().unwrap_or_else(|p| p.into_inner());
        if focused {
            for (&vid, rec) in views.iter() {
                rec.set_focused(vid == id);
            }
        } else if let Some(rec) = views.get(&id) {
            rec.set_focused(false);
        }
    }

    pub fn managed_windows(&self) -> Vec<ManagedWindow> {
        let mut list: Vec<ManagedWindow> = self
            .views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .map(|r| ManagedWindow {
                app_id: r.app_id.clone(),
                view_id: r.id,
                title: r.title(),
                focused: r.is_focused(),
            })
            .collect();
        list.sort_by_key(|w| w.view_id.raw());
        list
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct TestVsyncWaiter {
        arms: AtomicUsize,
        pending: Mutex<Vec<(WaftScreenId, Weak<dyn VsyncObserver>)>>,
    }

    impl TestVsyncWaiter {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                arms: AtomicUsize::new(0),
                pending: Mutex::new(Vec::new()),
            })
        }

        fn fire_all(&self) {
            let waiters = std::mem::take(&mut *self.pending.lock().unwrap());
            let now = web_time::Instant::now();
            let target = now + std::time::Duration::from_millis(8);
            for (_, weak) in waiters {
                if let Some(obs) = weak.upgrade() {
                    obs.vsync(now, target);
                }
            }
        }
    }

    impl VsyncWaiter for TestVsyncWaiter {
        fn next_vsync(&self, screen: WaftScreenId, observer: Weak<dyn VsyncObserver>) {
            self.arms.fetch_add(1, Ordering::AcqRel);
            self.pending.lock().unwrap().push((screen, observer));
        }
    }

    fn scheduler(in_sight: bool) -> (FrameScheduler, Arc<TestVsyncWaiter>, ViewEventReceiver) {
        let waiter = TestVsyncWaiter::new();
        let (tx, rx) = view_event_channel();
        let scheduler = FrameScheduler::new(
            tx,
            Arc::new(HostClock::new()),
            Some(waiter.clone()),
            None,
            in_sight,
            Some(WaftScreenId(1)),
        );
        (scheduler, waiter, rx)
    }

    #[test]
    fn another_request_recovers_a_dropped_wait() {
        let (scheduler, waiter, mut rx) = scheduler(true);
        scheduler.request_frame();
        assert!(waiter.pending.lock().unwrap().pop().is_some());

        scheduler.request_frame();
        waiter.fire_all();

        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));
    }

    #[test]
    fn visibility_update_recovers_a_dropped_wait_without_another_request() {
        let (scheduler, waiter, mut rx) = scheduler(true);
        scheduler.request_frame();
        assert!(waiter.pending.lock().unwrap().pop().is_some());

        scheduler.set_visibility(true, false, None);
        waiter.fire_all();

        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));
    }

    #[test]
    fn duplicate_requests_share_one_observer_and_deliver_one_frame() {
        let (scheduler, waiter, mut rx) = scheduler(true);
        scheduler.request_frame();
        scheduler.request_frame();
        let (_, duplicate) = waiter.pending.lock().unwrap().pop().unwrap();
        assert!(duplicate.ptr_eq(&waiter.pending.lock().unwrap()[0].1));

        waiter.fire_all();
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));
        let now = web_time::Instant::now();
        duplicate.upgrade().unwrap().vsync(now, now);
        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn frame_scheduler_holds_demand_while_hidden_and_limits_to_one_queued_frame() {
        let (sched, waiter, mut rx) = scheduler(false);

        // Request while occluded: must NOT arm vsync yet, and must NOT lose demand.
        sched.request_frame();
        assert_eq!(waiter.arms.load(Ordering::Acquire), 0);

        // Occlusion clears: immediately arms vsync and delivers 1 frame.
        sched.set_visibility(true, false, None);
        assert_eq!(waiter.arms.load(Ordering::Acquire), 1);
        waiter.fire_all();

        // While that frame sits unread in the queue, repeated requests must NOT arm another vsync.
        sched.request_frame();
        sched.request_frame();
        assert_eq!(waiter.arms.load(Ordering::Acquire), 1);

        // Once the guest reads that frame, the next request immediately arms vsync #2.
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));
        sched.request_frame();
        assert_eq!(waiter.arms.load(Ordering::Acquire), 2);
        waiter.fire_all();
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));
    }

    #[test]
    fn in_sight_override_delivers_frames_while_occluded_and_restores_on_clear() {
        let (sched, waiter, mut rx) = scheduler(false);

        sched.request_frame();
        assert_eq!(waiter.arms.load(Ordering::Acquire), 0);

        // Overriding in_sight=true immediately arms vsync and delivers frames despite physical occlusion.
        sched.set_in_sight_override(Some(true));
        assert!(sched.is_in_sight());
        assert_eq!(waiter.arms.load(Ordering::Acquire), 1);
        waiter.fire_all();
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));

        // Clearing override restores physical_in_sight=false, pausing subsequent frames.
        sched.set_in_sight_override(None);
        assert!(!sched.is_in_sight());
        sched.request_frame();
        assert_eq!(waiter.arms.load(Ordering::Acquire), 1);
    }

    #[test]
    fn holds_tick_at_max_frames_in_flight() {
        let (scheduler, waiter, mut rx) = scheduler(true);
        scheduler.request_frame();
        let _in_flight: Vec<_> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| scheduler.begin_frame())
            .collect();

        waiter.fire_all();

        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn completing_frame_arms_pending_tick() {
        let (scheduler, waiter, mut rx) = scheduler(true);
        let mut in_flight: Vec<_> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| scheduler.begin_frame())
            .collect();
        scheduler.request_frame();

        in_flight.pop();
        waiter.fire_all();

        assert!(matches!(rx.try_recv(), Some(ViewEvent::Frame { .. })));
    }

    #[test]
    fn completing_frame_after_close_does_not_arm() {
        let (scheduler, waiter, _rx) = scheduler(true);
        let mut in_flight: Vec<_> = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| scheduler.begin_frame())
            .collect();
        scheduler.request_frame();
        scheduler.close();

        in_flight.pop();

        assert_eq!(waiter.arms.load(Ordering::Acquire), 0);
    }

    #[test]
    fn frame_in_flight_drops_cleanly_after_scheduler_drop() {
        let (scheduler, waiter, _rx) = scheduler(true);
        let in_flight = scheduler.begin_frame();
        drop(scheduler);

        drop(in_flight);

        assert_eq!(waiter.arms.load(Ordering::Acquire), 0);
    }
}
