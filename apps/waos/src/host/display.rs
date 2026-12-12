//! Multi-app `WaftDisplayHub` (`DisplayFactory` + `WindowManager`) and per-app `WaftDisplay`.
//!
//! Pure capability layer with zero Waft `Entity` or widget dependencies; the reactive
//! `Entity<GuestViews>` driving view lifecycles lives in `crate::state::guest_views`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use waft_embedder::ViewId as WaftViewId;
use waft_services::SystemMouseCursor;
use waos_cap_views::{
    Display, DisplayFactory, ManagedWindow, Rect, RequestId, ScreenId, ScreenInfo, Size, View,
    ViewChange, ViewConfig, ViewError, ViewId, WindowManager,
};

use super::main_thread::MainThread;
use super::text_input::TextInputCmd;

/// Window mutation routed through `GuestViews`'s single FIFO command queue.
pub enum WindowCmd {
    SetFrame(Rect),
    SetTitle(String),
    SetMinSize(Option<Size>),
    SetMaxSize(Option<Size>),
    Show,
    Hide,
    Close,
    Drag,
    SetMaximized(bool),
    SetMinimized(bool),
    SetFullscreen {
        fullscreen: bool,
        screen: Option<ScreenId>,
    },
    Activate,
}

/// Narrow command channel from `WaftDisplay` / `WaftView` / `WaftWindow` to
/// `state::guest_views::GuestViews`.
pub enum GuestViewCmd {
    RequestView {
        app_id: String,
        request_id: RequestId,
        config: ViewConfig,
    },
    RequestFrame(WaftViewId),
    SetCursor(WaftViewId, SystemMouseCursor),
    SetHandlesBack(WaftViewId, bool),
    TextInput(WaftViewId, TextInputCmd),
    Window(WaftViewId, WindowCmd),
    FocusView(WaftViewId),
    CloseView(WaftViewId),
    CloseAppWindows(String),
}

/// Shared screen snapshot updated on `did_change_metrics`.
pub struct ScreensState {
    screens: Mutex<Vec<ScreenInfo>>,
    tx: watch::Sender<u64>,
}

impl ScreensState {
    pub fn new(initial: Vec<ScreenInfo>) -> Self {
        Self {
            screens: Mutex::new(initial),
            tx: watch::Sender::new(0),
        }
    }

    pub fn update(&self, next: Vec<ScreenInfo>) {
        *self.screens.lock().unwrap_or_else(|p| p.into_inner()) = next;
        self.tx.send_modify(|rev| *rev += 1);
    }
}

/// Per-app view list and change broadcast channel.
pub struct SharedViewsState {
    next_request_id: AtomicU64,
    active_views: Mutex<Vec<(ViewId, Arc<dyn View>)>>,
    changes: Mutex<ChangeBus>,
}

#[derive(Default)]
struct ChangeBus {
    subscribers: Vec<mpsc::UnboundedSender<ViewChange>>,
    /// `Added` / `RequestFailed` outcomes emitted before any subscriber attached (e.g. a guest
    /// calling `request_view()` during setup before `watch_views()`), drained into the first
    /// subscriber so fast synchronous hosts (embedded iOS/Deck tabs) never drop startup views.
    pending_before_subscriber: Vec<ViewChange>,
}

impl SharedViewsState {
    fn new() -> Self {
        Self {
            next_request_id: AtomicU64::new(1),
            active_views: Mutex::new(Vec::new()),
            changes: Mutex::new(ChangeBus::default()),
        }
    }

    fn alloc_request_id(&self) -> RequestId {
        RequestId::new(self.next_request_id.fetch_add(1, Ordering::Relaxed))
    }

    pub fn add_view(&self, view: Arc<dyn View>) {
        self.active_views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((view.id(), view.clone()));
        let mut bus = self.changes.lock().unwrap_or_else(|p| p.into_inner());
        bus.subscribers.retain(|tx| !tx.is_closed());
        if bus.subscribers.is_empty() {
            bus.pending_before_subscriber.push(ViewChange::Added(view));
        } else {
            bus.subscribers
                .retain(|tx| tx.send(ViewChange::Added(view.clone())).is_ok());
        }
    }

    pub fn remove_view(&self, id: ViewId) {
        self.active_views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(vid, _)| *vid != id);
        let mut bus = self.changes.lock().unwrap_or_else(|p| p.into_inner());
        bus.subscribers.retain(|tx| !tx.is_closed());
        if bus.subscribers.is_empty() {
            // Cancel any queued `Added` for this view rather than leaking a stale `Removed`
            // into a future launch of the same app.
            bus.pending_before_subscriber
                .retain(|change| !matches!(change, ViewChange::Added(v) if v.id() == id));
        } else {
            bus.subscribers
                .retain(|tx| tx.send(ViewChange::Removed(id)).is_ok());
        }
    }

    pub fn fail_request(&self, request_id: RequestId, error: ViewError) {
        let mut bus = self.changes.lock().unwrap_or_else(|p| p.into_inner());
        bus.subscribers.retain(|tx| !tx.is_closed());
        if bus.subscribers.is_empty() {
            bus.pending_before_subscriber
                .push(ViewChange::RequestFailed { request_id, error });
        } else {
            bus.subscribers.retain(|tx| {
                tx.send(ViewChange::RequestFailed {
                    request_id,
                    error: error.clone(),
                })
                .is_ok()
            });
        }
    }

    fn subscribe(&self) -> mpsc::UnboundedReceiver<ViewChange> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut bus = self.changes.lock().unwrap_or_else(|p| p.into_inner());
        for pending in bus.pending_before_subscriber.drain(..) {
            let _ = tx.send(pending);
        }
        bus.subscribers.push(tx);
        rx
    }
}

/// Multi-app display coordinator implementing both [`DisplayFactory`] and [`WindowManager`].
pub struct WaftDisplayHub {
    main: MainThread,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    screens: Arc<ScreensState>,
    per_app: Mutex<HashMap<String, Arc<SharedViewsState>>>,
    window_index: Mutex<HashMap<WaftViewId, ManagedWindow>>,
}

impl WaftDisplayHub {
    pub fn new(
        main: MainThread,
        view_tx: mpsc::UnboundedSender<GuestViewCmd>,
        screens: Arc<ScreensState>,
    ) -> Self {
        Self {
            main,
            view_tx,
            screens,
            per_app: Mutex::new(HashMap::new()),
            window_index: Mutex::new(HashMap::new()),
        }
    }

    pub fn screens_state(&self) -> &Arc<ScreensState> {
        &self.screens
    }

    pub fn state_for(&self, app_id: &str) -> Arc<SharedViewsState> {
        self.per_app
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(app_id.to_owned())
            .or_insert_with(|| Arc::new(SharedViewsState::new()))
            .clone()
    }

    pub fn register_window(&self, id: WaftViewId, app_id: String, title: String, focused: bool) {
        let mut index = self.window_index.lock().unwrap_or_else(|p| p.into_inner());
        if focused {
            for win in index.values_mut() {
                win.focused = false;
            }
        }
        index.insert(
            id,
            ManagedWindow {
                app_id,
                view_id: ViewId::new(id.0),
                title,
                focused,
            },
        );
    }

    pub fn unregister_window(&self, id: WaftViewId) {
        self.window_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
    }

    pub fn set_window_title(&self, id: WaftViewId, title: String) {
        if let Some(win) = self
            .window_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&id)
        {
            win.title = title;
        }
    }

    pub fn set_window_focus(&self, id: WaftViewId, focused: bool) {
        let mut index = self.window_index.lock().unwrap_or_else(|p| p.into_inner());
        if focused {
            for (vid, win) in index.iter_mut() {
                win.focused = *vid == id;
            }
        } else if let Some(win) = index.get_mut(&id) {
            win.focused = false;
        }
    }

    /// Requests the Waft application to quit with `exit_code`.
    pub fn quit(&self, exit_code: i32) {
        self.main.quit(exit_code);
    }
}

impl DisplayFactory for WaftDisplayHub {
    fn display_for(&self, app_id: &str) -> Arc<dyn Display> {
        Arc::new(WaftDisplay {
            app_id: app_id.to_owned(),
            view_tx: self.view_tx.clone(),
            screens: self.screens.clone(),
            shared: self.state_for(app_id),
        })
    }
}

impl WindowManager for WaftDisplayHub {
    fn windows(&self) -> Vec<ManagedWindow> {
        self.window_index
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn focus(&self, view_id: ViewId) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::FocusView(WaftViewId(view_id.raw())));
    }

    fn close(&self, view_id: ViewId) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::CloseView(WaftViewId(view_id.raw())));
    }

    fn close_app_windows(&self, app_id: &str) {
        let _ = self
            .view_tx
            .send(GuestViewCmd::CloseAppWindows(app_id.to_owned()));
    }
}

struct WaftDisplay {
    app_id: String,
    view_tx: mpsc::UnboundedSender<GuestViewCmd>,
    screens: Arc<ScreensState>,
    shared: Arc<SharedViewsState>,
}

impl Display for WaftDisplay {
    fn request_view(&self, config: ViewConfig) -> Result<RequestId, ViewError> {
        let request_id = self.shared.alloc_request_id();
        if self
            .view_tx
            .send(GuestViewCmd::RequestView {
                app_id: self.app_id.clone(),
                request_id,
                config,
            })
            .is_err()
        {
            return Err(ViewError::Closed);
        }
        Ok(request_id)
    }

    fn views(&self) -> Vec<Arc<dyn View>> {
        self.shared
            .active_views
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn subscribe_view_changes(&self) -> mpsc::UnboundedReceiver<ViewChange> {
        self.shared.subscribe()
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.screens
            .screens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn subscribe_screen_changes(&self) -> watch::Receiver<u64> {
        self.screens.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use waos_cap_views::{ViewMetrics, Window};

    use super::*;

    struct DummyView(ViewId);

    impl View for DummyView {
        fn id(&self) -> ViewId {
            self.0
        }
        fn request_id(&self) -> RequestId {
            RequestId::new(1)
        }
        fn metrics(&self) -> ViewMetrics {
            ViewMetrics::default()
        }
        fn window(&self) -> Option<Arc<dyn Window>> {
            None
        }
        fn request_frame(&self) {}
        fn present(&self) {}
        fn set_cursor(&self, _cursor: &str) {}
        fn take_events(&self) -> Option<mpsc::UnboundedReceiver<waos_cap_views::ViewEvent>> {
            None
        }
    }

    #[test]
    fn shared_views_state_buffers_pre_subscriber_added_and_cancels_on_remove() {
        let state = SharedViewsState::new();
        let v1 = Arc::new(DummyView(ViewId::new(10)));
        let v2 = Arc::new(DummyView(ViewId::new(20)));

        state.add_view(v1);
        state.add_view(v2);
        // Removing v1 before any subscriber connects cancels its pending Added instead of
        // leaking a stale Removed event into a future subscriber.
        state.remove_view(ViewId::new(10));

        let mut rx = state.subscribe();
        match rx.try_recv() {
            Ok(ViewChange::Added(v)) => assert_eq!(v.id(), ViewId::new(20)),
            other => panic!("expected buffered Added(20), got {:?}", other.is_ok()),
        }
        assert!(rx.try_recv().is_err());
    }
}
