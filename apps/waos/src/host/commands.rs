//! Cross-thread command channel from WaOS capability handles onto `waft::App`'s main thread.
//!
//! Because `tokio::sync::mpsc` wakes Waft's `AppCell` executor directly, no custom waker or
//! manual `!Send` future poller is needed.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot};
use waft_embedder::ViewId as WaftViewId;
use waft_services::SystemMouseCursor;
use waos_cap_clipboard::{CopyOptions, DataDraft, DataItem, TransferError};
use waos_cap_file_picker::{
    FolderOptions as PickerFolderOptions, OpenOptions as PickerOpenOptions, PickerError,
    SaveOptions as PickerSaveOptions,
};
use waos_cap_views::{Rect, RequestId, ScreenId, Size, ViewConfig};

pub(crate) enum MainCmd {
    RequestView {
        app_id: String,
        request_id: RequestId,
        config: ViewConfig,
    },
    RequestFrame(WaftViewId),
    SetCursor(WaftViewId, SystemMouseCursor),
    Window(WaftViewId, WindowCmd),
    CloseAppWindows(String),
    ClipboardItems {
        reply: oneshot::Sender<Vec<Arc<dyn DataItem>>>,
    },
    ClipboardRead {
        id: u64,
        mime: String,
        reply: oneshot::Sender<Result<Vec<u8>, TransferError>>,
    },
    ClipboardDropItem(u64),
    ClipboardWrite {
        items: Vec<DataDraft>,
        options: CopyOptions,
        reply: oneshot::Sender<Result<(), TransferError>>,
    },
    PickOpenFile {
        parent: Option<WaftViewId>,
        options: PickerOpenOptions,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    },
    PickOpenFiles {
        parent: Option<WaftViewId>,
        options: PickerOpenOptions,
        reply: oneshot::Sender<Result<Vec<PathBuf>, PickerError>>,
    },
    PickOpenFolder {
        parent: Option<WaftViewId>,
        options: PickerFolderOptions,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    },
    PickSaveFile {
        parent: Option<WaftViewId>,
        options: PickerSaveOptions,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    },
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
}

impl MainBridge {
    pub(crate) fn new(tx: mpsc::UnboundedSender<MainCmd>) -> Self {
        Self { tx }
    }

    pub(crate) fn send(&self, cmd: MainCmd) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub(crate) fn send_window(&self, id: WaftViewId, cmd: WindowCmd) {
        let _ = self.send(MainCmd::Window(id, cmd));
    }
}
