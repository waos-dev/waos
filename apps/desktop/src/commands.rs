//! Main-thread command channel bridging async background tasks to `waft-embedder`.

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use waft_embedder::{Dispatcher, SystemMouseCursorKind, ViewId as WaftViewId};
use waos_cap_views::{Rect, ScreenId, Size, View, ViewConfig, ViewError};

pub(crate) enum MainCmd {
    RequestView {
        config: ViewConfig,
        reply: oneshot::Sender<Result<Arc<dyn View>, ViewError>>,
    },
    RequestFrame(WaftViewId),
    SetCursor(WaftViewId, SystemMouseCursorKind),
    Window(WaftViewId, WindowCmd),
    Quit(i32),
}

pub(crate) enum WindowCmd {
    Frame(oneshot::Sender<Rect>),
    SetFrame(Rect),
    SetTitle(String),
    SetMinSize(Option<Size>),
    SetMaxSize(Option<Size>),
    Show,
    Hide,
    Close,
    Drag,
    IsMaximized(oneshot::Sender<bool>),
    SetMaximized(bool),
    SetMinimized(bool),
    IsFullscreen(oneshot::Sender<bool>),
    SetFullscreen(bool, Option<ScreenId>),
    Activate,
}

#[derive(Clone)]
pub(crate) struct MainBridge {
    tx: mpsc::UnboundedSender<MainCmd>,
    dispatcher: Arc<dyn Dispatcher>,
}

impl MainBridge {
    pub(crate) fn new(tx: mpsc::UnboundedSender<MainCmd>, dispatcher: Arc<dyn Dispatcher>) -> Self {
        Self { tx, dispatcher }
    }

    pub(crate) fn send(&self, cmd: MainCmd) -> bool {
        let ok = self.tx.send(cmd).is_ok();
        if ok {
            self.dispatcher.wake_now();
        }
        ok
    }

    pub(crate) fn send_window(&self, id: WaftViewId, cmd: WindowCmd) {
        let _ = self.send(MainCmd::Window(id, cmd));
    }

    /// Sends a synchronous query command to the main thread and blocks for its reply.
    pub(crate) fn query<T>(&self, build: impl FnOnce(oneshot::Sender<T>) -> MainCmd) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        if !self.send(build(tx)) {
            return None;
        }
        rx.blocking_recv().ok()
    }
}
