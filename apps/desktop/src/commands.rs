//! Main-thread command channel bridging async background tasks to `waft-embedder`.

use std::sync::Arc;

use tokio::sync::mpsc;
use waft_embedder::{Dispatcher, SystemMouseCursorKind, ViewId as WaftViewId};
use waos_cap_views::{Rect, RequestId, ScreenId, Size, ViewConfig};

pub(crate) enum MainCmd {
    RequestView {
        request_id: RequestId,
        config: ViewConfig,
    },
    RequestFrame(WaftViewId),
    SetCursor(WaftViewId, SystemMouseCursorKind),
    Window(WaftViewId, WindowCmd),
    Quit(i32),
}

pub(crate) enum WindowCmd {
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
}
