//! User-space application lifecycle, activity assertions, and freeze policy (`waos-cap-lifecycle`),
//! bound at `/svc/lifecycle`.
//!
//! Follows the microkernel separation used by iOS (`runningboardd` + XNU `task_suspend`) and
//! Android (`OomAdjuster`/`CachedAppOptimizer` + Linux `cgroup.freeze`):
//! - **Kernel mechanism (`waos-kernel`)** owns reversible [`JobHandle::set_suspended`].
//! - **User-space coordination (this crate)** derives [`LifecycleState`] from view visibility
//!   ([`Presence`]), tracks generic RAII keep-alive assertions ([`ActivityTracker`] /
//!   [`ActivityLease`], analogous to iOS `RBSAssertion` / Android `WakeLock`), and applies
//!   [`FreezePolicy`] to toggle each app's [`JobHandle`].

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use waos_cap_clocks::{HostClock, MonotonicClock};
use waos_kernel::{JobHandle, RevokeToken, WatchStream};

/// Service capability name for application lifecycle (`/svc/lifecycle`).
pub const CAP_LIFECYCLE: &str = "lifecycle";

/// Application visibility and host suspension state (Flutter `AppLifecycleState` without
/// `Detached`, which is process exit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LifecycleState {
    /// Visible on screen and focused for user input.
    #[default]
    Resumed,
    /// Visible on screen, not currently focused for input.
    Inactive,
    /// Not currently visible (minimized, occluded, or background tab).
    Hidden,
    /// Host itself is suspended in the background (mobile); apps should save state promptly.
    Paused,
}

impl LifecycleState {
    pub fn in_sight(self) -> bool {
        matches!(self, Self::Resumed | Self::Inactive)
    }
}

/// Visibility and focus state of a single view belonging to an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presence {
    pub on_screen: bool,
    pub occluded: bool,
    pub focused: bool,
}

impl Presence {
    pub fn in_sight(self) -> bool {
        self.on_screen && !self.occluded
    }
}

/// Derives an app's [`LifecycleState`] from all of its active views: the app takes the state of
/// its most foreground view. Returns `None` when the app currently has no views.
pub fn state_of_views(views: impl IntoIterator<Item = Presence>) -> Option<LifecycleState> {
    views
        .into_iter()
        .map(|view| match (view.in_sight(), view.focused) {
            (true, true) => LifecycleState::Resumed,
            (true, false) => LifecycleState::Inactive,
            (false, _) => LifecycleState::Hidden,
        })
        .min_by_key(|state| match state {
            LifecycleState::Resumed => 0u8,
            LifecycleState::Inactive => 1,
            LifecycleState::Hidden => 2,
            LifecycleState::Paused => 3,
        })
}

/// Pure policy deciding when an out-of-sight app with no active assertions should be suspended.
///
/// Mirrors Android's Cached App Freezer (~10 s hidden debounce) and iOS RunningBoard's background
/// grace window (~5 s total, so WaOS freezes apps after 3 s). Desktop defaults to never freezing
/// hidden windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreezePolicy {
    pub freeze_hidden_after: Option<Duration>,
    pub suspend_grace_period: Duration,
}

impl FreezePolicy {
    pub const fn desktop() -> Self {
        Self {
            freeze_hidden_after: None,
            suspend_grace_period: Duration::ZERO,
        }
    }

    pub const fn mobile() -> Self {
        Self {
            freeze_hidden_after: Some(Duration::from_secs(10)),
            suspend_grace_period: Duration::from_secs(3),
        }
    }

    pub const fn current_platform() -> Self {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            Self::mobile()
        } else {
            Self::desktop()
        }
    }

    /// Evaluates whether an app in `state` (in state for `in_state_for`, out of sight for
    /// `out_of_sight_for`) with `active_leases` active assertions (idle for `since_last_idle`)
    /// should be suspended.
    pub fn should_suspend(
        &self,
        state: LifecycleState,
        in_state_for: Duration,
        out_of_sight_for: Option<Duration>,
        active_leases: usize,
        since_last_idle: Option<Duration>,
    ) -> bool {
        if active_leases > 0 {
            return false;
        }
        let (delay, waited) = match (state, out_of_sight_for) {
            (LifecycleState::Resumed | LifecycleState::Inactive, _) | (_, None) => return false,
            (LifecycleState::Hidden, Some(out_of_sight_for)) => match self.freeze_hidden_after {
                Some(delay) => (delay, out_of_sight_for),
                None => return false,
            },
            (LifecycleState::Paused, Some(_)) => (self.suspend_grace_period, in_state_for),
        };
        let idle_for = match since_last_idle {
            Some(since) => waited.min(since),
            None => waited,
        };
        idle_for >= delay
    }
}

/// Generic RAII keep-alive assertion (analogous to iOS `RBSAssertion` / Android `WakeLock`).
///
/// While at least one [`ActivityLease`] is alive for an app, [`Lifecycle`] keeps its [`JobHandle`]
/// resumed; dropping the last lease records an idle timestamp so freeze debounce restarts cleanly.
pub struct ActivityLease {
    lifecycle: Lifecycle,
}

impl Drop for ActivityLease {
    fn drop(&mut self) {
        self.lifecycle.release_lease();
    }
}

/// Lightweight handle handed to capabilities (e.g. Audio, Microphone, future Camera/downloads) so
/// they can hold generic [`ActivityLease`]s without knowing about lifecycle states or freeze policy.
#[derive(Clone)]
pub struct ActivityTracker {
    lifecycle: Lifecycle,
}

impl ActivityTracker {
    /// Acquires a keep-alive assertion that immediately resumes a suspended app and holds it
    /// active until the returned [`ActivityLease`] is dropped.
    pub fn acquire(&self) -> ActivityLease {
        self.lifecycle.acquire_lease()
    }
}

struct Tracking {
    has_views: bool,
    view_state: LifecycleState,
    host_suspended: bool,
    state: LifecycleState,
    state_since_ns: u64,
    out_of_sight_since_ns: Option<u64>,
    active_leases: usize,
    last_idle_ns: Option<u64>,
    policy_suspended: bool,
    job: Option<JobHandle>,
}

struct Parts {
    clock: Arc<dyn MonotonicClock>,
    tracking: Mutex<Tracking>,
    state_tx: watch::Sender<LifecycleState>,
}

/// Shared lifecycle controller for one app (and all child processes in its kernel [`JobHandle`]).
#[derive(Clone)]
pub struct Lifecycle(Arc<Parts>);

impl Lifecycle {
    pub fn new(clock: Arc<dyn MonotonicClock>) -> Self {
        let now_ns = clock.now_nanos();
        let (state_tx, _) = watch::channel(LifecycleState::Resumed);
        Self(Arc::new(Parts {
            clock,
            tracking: Mutex::new(Tracking {
                has_views: false,
                view_state: LifecycleState::Resumed,
                host_suspended: false,
                state: LifecycleState::Resumed,
                state_since_ns: now_ns,
                out_of_sight_since_ns: None,
                active_leases: 0,
                last_idle_ns: None,
                policy_suspended: false,
                job: None,
            }),
            state_tx,
        }))
    }

    pub fn host() -> Self {
        Self::new(Arc::new(HostClock::new()))
    }

    /// Attaches the app's kernel [`JobHandle`] so suspend/resume decisions directly drive
    /// `JobHandle::set_suspended` for the entire app process tree.
    pub fn attach_job(&self, job: JobHandle) {
        let mut t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        t.job = Some(job);
        sync_job_locked(&t);
    }

    /// Returns a capability-facing [`ActivityTracker`] for acquiring generic [`ActivityLease`]s.
    pub fn activity(&self) -> ActivityTracker {
        ActivityTracker {
            lifecycle: self.clone(),
        }
    }

    /// Acquires a keep-alive assertion directly.
    pub fn acquire_lease(&self) -> ActivityLease {
        let mut t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        t.active_leases += 1;
        sync_job_locked(&t);
        ActivityLease {
            lifecycle: self.clone(),
        }
    }

    fn release_lease(&self) {
        let now_ns = self.0.clock.now_nanos();
        let mut t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        t.active_leases = t.active_leases.saturating_sub(1);
        if t.active_leases == 0 {
            t.last_idle_ns = Some(now_ns);
        }
        sync_job_locked(&t);
    }

    pub fn state(&self) -> LifecycleState {
        *self.0.state_tx.borrow()
    }

    pub fn subscribe_state(&self) -> watch::Receiver<LifecycleState> {
        self.0.state_tx.subscribe()
    }

    /// Returns whether the app's kernel job is currently suspended.
    pub fn is_suspended(&self) -> bool {
        let t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        effective_suspended(&t)
    }

    /// Updates this app's lifecycle from all of its active views; returning to sight immediately
    /// resumes the kernel job without waiting for a policy tick.
    ///
    /// When an app that previously owned views drops to zero views, its view state transitions to
    /// [`LifecycleState::Hidden`] so freeze policies can reclaim idle windowless processes. Apps
    /// that never opened views (e.g. CLI tools) remain unaffected.
    pub fn follow_views(&self, views: impl IntoIterator<Item = Presence>) {
        let now_ns = self.0.clock.now_nanos();
        let mut t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        match state_of_views(views) {
            Some(derived) => {
                t.has_views = true;
                t.view_state = derived;
            }
            None if t.has_views => {
                t.has_views = false;
                t.view_state = LifecycleState::Hidden;
            }
            None => return,
        }
        self.recompute_locked(&mut t, now_ns);
    }

    /// Updates whether the host shell itself is suspended in the background.
    pub fn set_host_suspended(&self, suspended: bool) {
        let now_ns = self.0.clock.now_nanos();
        let mut t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        if t.host_suspended == suspended {
            return;
        }
        t.host_suspended = suspended;
        self.recompute_locked(&mut t, now_ns);
    }

    /// Evaluates `policy` at the current clock instant and suspends or resumes the attached job.
    pub fn apply_policy(&self, policy: &FreezePolicy) {
        let now_ns = self.0.clock.now_nanos();
        let mut t = self.0.tracking.lock().unwrap_or_else(|p| p.into_inner());
        let in_state_for = Duration::from_nanos(now_ns.saturating_sub(t.state_since_ns));
        let out_of_sight_for = t
            .out_of_sight_since_ns
            .map(|since| Duration::from_nanos(now_ns.saturating_sub(since)));
        let since_last_idle = if t.active_leases == 0 {
            t.last_idle_ns
                .map(|ended| Duration::from_nanos(now_ns.saturating_sub(ended)))
        } else {
            None
        };
        t.policy_suspended = policy.should_suspend(
            t.state,
            in_state_for,
            out_of_sight_for,
            t.active_leases,
            since_last_idle,
        );
        sync_job_locked(&t);
    }

    fn recompute_locked(&self, t: &mut Tracking, now_ns: u64) {
        let next = if t.host_suspended {
            LifecycleState::Paused
        } else {
            t.view_state
        };
        if next != t.state {
            t.state = next;
            t.state_since_ns = now_ns;
            if next.in_sight() {
                t.out_of_sight_since_ns = None;
                t.policy_suspended = false;
            } else if t.out_of_sight_since_ns.is_none() {
                t.out_of_sight_since_ns = Some(now_ns);
            }
            self.0.state_tx.send_replace(next);
        } else if next.in_sight() && t.policy_suspended {
            t.policy_suspended = false;
        }
        sync_job_locked(t);
    }
}

fn effective_suspended(t: &Tracking) -> bool {
    t.policy_suspended && t.active_leases == 0 && !t.state.in_sight()
}

fn sync_job_locked(t: &Tracking) {
    if let Some(job) = &t.job {
        let _ = job.set_suspended(effective_suspended(t));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleError {
    Revoked,
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LifecycleError::Revoked => f.write_str("lifecycle capability revoked"),
        }
    }
}

impl std::error::Error for LifecycleError {}

/// Live-revocable capability handle bound at `/svc/lifecycle`.
#[derive(Clone)]
pub struct LifecycleHandle {
    inner: Lifecycle,
    revoke: RevokeToken,
}

impl LifecycleHandle {
    pub fn new(inner: Lifecycle, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn lifecycle(&self) -> &Lifecycle {
        &self.inner
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    pub fn state(&self) -> Result<LifecycleState, LifecycleError> {
        if self.revoke.is_revoked() {
            return Err(LifecycleError::Revoked);
        }
        Ok(self.inner.state())
    }

    pub fn subscribe_changes(&self) -> Result<WatchStream, LifecycleError> {
        if self.revoke.is_revoked() {
            return Err(LifecycleError::Revoked);
        }
        Ok(self.revoke.watch(self.inner.subscribe_state()))
    }
}

/// Read-only point-in-time snapshot of a tracked app's lifecycle state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LifecycleSnapshot {
    pub app_id: String,
    pub state: LifecycleState,
    pub is_suspended: bool,
}

/// Host-side registry mapping each running `app_id` to its shared [`Lifecycle`].
pub struct LifecycleRegistry {
    clock: Arc<dyn MonotonicClock>,
    host_suspended: AtomicBool,
    apps: Mutex<HashMap<String, Lifecycle>>,
}

impl LifecycleRegistry {
    pub fn new(clock: Arc<dyn MonotonicClock>) -> Self {
        Self {
            clock,
            host_suspended: AtomicBool::new(false),
            apps: Mutex::new(HashMap::new()),
        }
    }

    pub fn host() -> Self {
        Self::new(Arc::new(HostClock::new()))
    }

    pub fn get_or_create(&self, app_id: &str) -> Lifecycle {
        let mut apps = self.apps.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = apps.get(app_id) {
            return existing.clone();
        }
        let lc = Lifecycle::new(self.clock.clone());
        if self.host_suspended.load(Ordering::Acquire) {
            lc.set_host_suspended(true);
        }
        apps.insert(app_id.to_owned(), lc.clone());
        lc
    }

    pub fn get(&self, app_id: &str) -> Option<Lifecycle> {
        self.apps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(app_id)
            .cloned()
    }

    pub fn remove(&self, app_id: &str) {
        self.apps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(app_id);
    }

    pub fn is_host_suspended(&self) -> bool {
        self.host_suspended.load(Ordering::Acquire)
    }

    pub fn set_host_suspended(&self, suspended: bool) {
        if self.host_suspended.swap(suspended, Ordering::AcqRel) == suspended {
            return;
        }
        let all: Vec<Lifecycle> = self
            .apps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for lc in all {
            lc.set_host_suspended(suspended);
        }
    }

    pub fn apply_freeze_policy(&self, policy: &FreezePolicy) {
        let all: Vec<Lifecycle> = self
            .apps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for lc in all {
            lc.apply_policy(policy);
        }
    }

    /// Returns a read-only snapshot of all tracked apps without waking suspended jobs.
    pub fn snapshot(&self) -> Vec<LifecycleSnapshot> {
        let mut out: Vec<LifecycleSnapshot> = self
            .apps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(app_id, lc)| LifecycleSnapshot {
                app_id: app_id.clone(),
                state: lc.state(),
                is_suspended: lc.is_suspended(),
            })
            .collect();
        out.sort_by(|a, b| a.app_id.cmp(&b.app_id));
        out
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;
    use waos_cap_clocks::SimulatedClock;
    use waos_kernel::Kernel;

    use super::*;

    const FOCUSED: Presence = Presence {
        on_screen: true,
        occluded: false,
        focused: true,
    };
    const VISIBLE: Presence = Presence {
        on_screen: true,
        occluded: false,
        focused: false,
    };
    const HIDDEN: Presence = Presence {
        on_screen: false,
        occluded: false,
        focused: false,
    };
    const OCCLUDED: Presence = Presence {
        on_screen: true,
        occluded: true,
        focused: true,
    };

    #[test]
    fn state_of_views_picks_most_foreground_view() {
        assert_eq!(state_of_views([]), None);
        assert_eq!(
            state_of_views([HIDDEN, FOCUSED, VISIBLE]),
            Some(LifecycleState::Resumed)
        );
        assert_eq!(
            state_of_views([HIDDEN, VISIBLE]),
            Some(LifecycleState::Inactive)
        );
        assert_eq!(
            state_of_views([HIDDEN, OCCLUDED]),
            Some(LifecycleState::Hidden)
        );
    }

    #[tokio::test]
    async fn mobile_policy_suspends_job_after_delay_and_respects_activity_leases() {
        let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let job = kernel.root_job().create_child().unwrap();
        let lc = Lifecycle::new(clock.clone());
        lc.attach_job(job.clone());
        let policy = FreezePolicy::mobile();

        lc.follow_views([HIDDEN]);
        assert_eq!(lc.state(), LifecycleState::Hidden);
        clock.advance(Duration::from_secs(9));
        lc.apply_policy(&policy);
        assert!(!job.is_suspended());

        clock.advance(Duration::from_secs(1));
        lc.apply_policy(&policy);
        assert!(job.is_suspended());

        // Acquiring a generic ActivityLease immediately resumes the kernel job.
        let lease = lc.activity().acquire();
        assert!(!job.is_suspended());
        lc.apply_policy(&policy);
        assert!(!job.is_suspended());

        // Dropping the lease restarts the debounce window so track gaps don't freeze mid-gap.
        drop(lease);
        lc.apply_policy(&policy);
        assert!(!job.is_suspended());
        clock.advance(Duration::from_secs(10));
        lc.apply_policy(&policy);
        assert!(job.is_suspended());

        // Returning to foreground resumes immediately without waiting for policy tick.
        lc.follow_views([FOCUSED]);
        assert!(!job.is_suspended());
    }

    #[tokio::test]
    async fn host_suspension_suspends_job_after_grace_period() {
        let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let job = kernel.root_job().create_child().unwrap();
        let registry = LifecycleRegistry::new(clock.clone());
        let lc = registry.get_or_create("demo");
        lc.attach_job(job.clone());
        let policy = FreezePolicy::mobile();

        registry.set_host_suspended(true);
        assert_eq!(lc.state(), LifecycleState::Paused);
        assert!(!job.is_suspended());

        clock.advance(Duration::from_secs(2));
        registry.apply_freeze_policy(&policy);
        assert!(!job.is_suspended());

        clock.advance(Duration::from_secs(1));
        registry.apply_freeze_policy(&policy);
        assert!(job.is_suspended());

        registry.set_host_suspended(false);
        assert_eq!(lc.state(), LifecycleState::Resumed);
        assert!(!job.is_suspended());
    }

    #[test]
    fn desktop_policy_never_freezes_hidden_windows() {
        let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
        let lc = Lifecycle::new(clock.clone());
        lc.follow_views([HIDDEN]);
        clock.advance(Duration::from_secs(3600));
        lc.apply_policy(&FreezePolicy::desktop());
        assert!(!lc.is_suspended());
    }

    #[test]
    fn closing_last_view_transitions_to_hidden_without_affecting_headless_apps() {
        let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
        let lc = Lifecycle::new(clock.clone());
        // Headless CLI apps that never owned a view stay Resumed when given an empty view list.
        lc.follow_views([]);
        assert_eq!(lc.state(), LifecycleState::Resumed);

        // Once an app opens a view and later closes its last view, it becomes Hidden.
        lc.follow_views([FOCUSED]);
        assert_eq!(lc.state(), LifecycleState::Resumed);
        lc.follow_views([]);
        assert_eq!(lc.state(), LifecycleState::Hidden);
    }
}
