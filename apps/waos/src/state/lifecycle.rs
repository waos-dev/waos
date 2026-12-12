//! Shell-side lifecycle coordinator bridging Waft host suspension and view [`Presence`] into
//! `LifecycleRegistry` and `Gpu::set_suspended` / `drain_all_devices`.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use waft::AppLifecycleState;
use waos_cap_gpu::Gpu;
use waos_cap_lifecycle::{LifecycleRegistry, Presence};

const REQUEST_LEASE_GRACE: Duration = Duration::from_secs(2);

/// Coordinates host background suspension (GPU gate + off-thread drain) and per-app lifecycle
/// presence updates without cluttering `GuestViews`.
pub struct AppLifecycleCoordinator {
    gpu: Arc<Gpu>,
    registry: Arc<LifecycleRegistry>,
    runtime: tokio::runtime::Handle,
}

impl AppLifecycleCoordinator {
    pub fn new(
        gpu: Arc<Gpu>,
        registry: Arc<LifecycleRegistry>,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            gpu,
            registry,
            runtime,
        }
    }

    pub fn is_host_suspended(&self) -> bool {
        self.registry.is_host_suspended()
    }

    /// Handles a host `AppLifecycleState` transition. Returns `true` when resuming from `Paused`
    /// so the caller can flush any deferred hidden-view frames.
    pub fn on_host_lifecycle_changed(&self, state: AppLifecycleState) -> bool {
        if state == AppLifecycleState::Paused {
            self.gpu.set_suspended(true);
            self.registry.set_host_suspended(true);
            let gpu = self.gpu.clone();
            let _ = thread::Builder::new()
                .name("waos-gpu-drain".to_owned())
                .spawn(move || gpu.drain_all_devices());
            false
        } else if self.registry.is_host_suspended() {
            self.gpu.set_suspended(false);
            self.registry.set_host_suspended(false);
            true
        } else {
            false
        }
    }

    /// Pushes each app's derived view [`Presence`] list into its [`Lifecycle`].
    pub fn sync_app_presences(&self, by_app: HashMap<String, Vec<Presence>>) {
        for (app_id, presences) in by_app {
            if let Some(lc) = self.registry.get(&app_id) {
                lc.follow_views(presences);
            }
        }
    }

    /// Notifies `app_id`'s [`Lifecycle`] that all of its views have been closed.
    pub fn notify_views_cleared(&self, app_id: &str) {
        if let Some(lc) = self.registry.get(app_id) {
            lc.follow_views([]);
        }
    }

    /// Holds a brief [`ActivityLease`](waos_cap_lifecycle::ActivityLease) so a suspended app wakes
    /// immediately to handle an incoming host request (e.g. `CloseRequested` or `PopRoute`).
    pub fn pulse_request_lease(&self, app_id: &str) {
        let Some(lc) = self.registry.get(app_id) else {
            return;
        };
        let lease = lc.acquire_lease();
        self.runtime.spawn(async move {
            tokio::time::sleep(REQUEST_LEASE_GRACE).await;
            drop(lease);
        });
    }
}
