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
use std::sync::{Arc, Mutex, Weak};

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

/// Read-only point-in-time diagnostic snapshot of one live guest view.
#[derive(Clone, Debug)]
pub struct ViewSnapshot {
    pub view_id: ViewId,
    pub app_id: String,
    pub title: String,
    pub focused: bool,
    pub in_sight: bool,
    pub metrics: ViewMetrics,
    pub queued_input: usize,
    pub pending_frame: bool,
}

/// Host-owned per-view frame scheduler enforcing level-triggered demand, visibility gating,
/// screen-migration generation safety, and at-most-one queued `ViewEvent::Frame`.
#[derive(Clone)]
pub struct FrameScheduler(Arc<SchedulerCore>);

struct SchedulerCore {
    state: Mutex<SchedulerState>,
    events_tx: ViewEventSender,
    clock: Arc<HostClock>,
    vsync_waiter: Option<Arc<dyn VsyncWaiter>>,
    fallback_ticker: Option<FallbackFrameTicker>,
}

struct SchedulerState {
    wants_frame: bool,
    in_sight: bool,
    host_suspended: bool,
    screen_id: Option<WaftScreenId>,
    active_ticket: Option<Arc<VsyncTicket>>,
    fallback_armed: bool,
    generation: u64,
    closed: bool,
}

/// One armed vsync registration tied to a specific scheduler generation.
///
/// Dropping this ticket invalidates the `Weak<dyn VsyncObserver>` handed to
/// `VsyncWaiter::next_vsync`, preventing stale ticks from a closed view or previous screen.
struct VsyncTicket {
    core: Weak<SchedulerCore>,
    generation: u64,
}

impl VsyncObserver for VsyncTicket {
    fn vsync(&self, at: web_time::Instant, display_time: web_time::Instant) {
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let lead = display_time.saturating_duration_since(at);
        let target_ns = core
            .clock
            .now_nanos()
            .saturating_add(lead.as_nanos().min(u128::from(u64::MAX)) as u64);
        FrameScheduler(core).deliver_tick(self.generation, target_ns);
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
                in_sight: initial_in_sight,
                host_suspended: false,
                screen_id: initial_screen,
                active_ticket: None,
                fallback_armed: false,
                generation: 0,
                closed: false,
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
        {
            let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.closed || self.0.events_tx.has_pending_frame() {
                return;
            }
            st.wants_frame = true;
        }
        self.maybe_arm();
    }

    /// Pushes authoritative visibility, host suspension, and screen assignment from the placement
    /// controller, re-evaluating vsync eligibility immediately.
    pub fn set_visibility(
        &self,
        in_sight: bool,
        host_suspended: bool,
        screen_id: Option<WaftScreenId>,
    ) {
        {
            let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.closed {
                return;
            }
            let screen_changed = screen_id.is_some() && st.screen_id != screen_id;
            st.in_sight = in_sight;
            st.host_suspended = host_suspended;
            if let Some(sid) = screen_id {
                st.screen_id = Some(sid);
            }
            if screen_changed && st.active_ticket.is_some() {
                st.generation = st.generation.wrapping_add(1);
                st.active_ticket = None;
            }
        }
        self.maybe_arm();
    }

    /// Stops all future vsync deliveries and cancels any armed ticket.
    pub fn close(&self) {
        let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        st.closed = true;
        st.wants_frame = false;
        st.active_ticket = None;
        st.fallback_armed = false;
        st.generation = st.generation.wrapping_add(1);
    }

    pub fn is_in_sight(&self) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .in_sight
    }

    /// Fires one frame delivery using the current clock (fallback ticker on headless hosts).
    pub fn fire_fallback_tick(&self) {
        let generation = {
            let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            st.fallback_armed = false;
            st.generation
        };
        self.deliver_tick(generation, self.0.clock.now_nanos());
    }

    fn maybe_arm(&self) {
        enum ArmAction {
            None,
            Vsync {
                screen: WaftScreenId,
                observer: Weak<dyn VsyncObserver>,
            },
            Fallback,
        }

        let action = {
            let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.closed
                || !st.wants_frame
                || !st.in_sight
                || st.host_suspended
                || st.active_ticket.is_some()
                || st.fallback_armed
                || self.0.events_tx.has_pending_frame()
            {
                return;
            }
            if self.0.vsync_waiter.is_some()
                && let Some(screen) = st.screen_id
            {
                st.generation = st.generation.wrapping_add(1);
                let ticket = Arc::new(VsyncTicket {
                    core: Arc::downgrade(&self.0),
                    generation: st.generation,
                });
                let observer: Weak<dyn VsyncObserver> =
                    Arc::downgrade(&ticket) as Weak<dyn VsyncObserver>;
                st.active_ticket = Some(ticket);
                ArmAction::Vsync { screen, observer }
            } else if self.0.fallback_ticker.is_some() {
                st.fallback_armed = true;
                ArmAction::Fallback
            } else {
                ArmAction::None
            }
        };

        match action {
            ArmAction::None => {}
            ArmAction::Vsync { screen, observer } => {
                if let Some(waiter) = &self.0.vsync_waiter {
                    waiter.next_vsync(screen, observer);
                }
            }
            ArmAction::Fallback => {
                if let Some(fallback) = &self.0.fallback_ticker {
                    fallback(self.clone());
                }
            }
        }
    }

    fn deliver_tick(&self, generation: u64, target_display_time_ns: u64) {
        let mut st = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.generation != generation {
            return;
        }
        st.active_ticket = None;
        if st.closed || !st.wants_frame || !st.in_sight || st.host_suspended {
            return;
        }
        st.wants_frame = false;
        let _ = self.0.events_tx.send(ViewEvent::Frame {
            timestamp_ns: target_display_time_ns,
        });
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
    focused: AtomicBool,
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
        let input = Arc::new(InputRouter::new(
            events_tx.clone(),
            events_taken.clone(),
            spec.input_clocks,
            spec.pointer_ids,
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
            focused: AtomicBool::new(spec.focused),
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
        self.focused.load(Ordering::Acquire)
    }

    pub fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
    }

    pub fn set_visibility(
        &self,
        in_sight: bool,
        host_suspended: bool,
        screen_id: Option<WaftScreenId>,
    ) {
        if let Some(surface) = &self.surface {
            surface.set_occluded(!in_sight || host_suspended);
        }
        self.frame_scheduler
            .set_visibility(in_sight, host_suspended, screen_id);
    }

    pub fn snapshot(&self) -> ViewSnapshot {
        ViewSnapshot {
            view_id: self.id,
            app_id: self.app_id.clone(),
            title: self.title(),
            focused: self.is_focused(),
            in_sight: self.frame_scheduler.is_in_sight(),
            metrics: *self.metrics.lock().unwrap_or_else(|p| p.into_inner()),
            queued_input: self.events_tx.queued_len(),
            pending_frame: self.events_tx.has_pending_frame(),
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

    #[test]
    fn frame_scheduler_holds_demand_while_hidden_and_limits_to_one_queued_frame() {
        let waiter = TestVsyncWaiter::new();
        let clock = Arc::new(HostClock::new());
        let (tx, mut rx) = view_event_channel();
        let sched = FrameScheduler::new(
            tx,
            clock,
            Some(waiter.clone()),
            None,
            false,
            Some(WaftScreenId(1)),
        );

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
}
