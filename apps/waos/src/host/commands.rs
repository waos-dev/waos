//! Main-thread command channel and non-blocking `!Send` future driver for `waft-embedder`.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use tokio::sync::{mpsc, oneshot};
use waft_embedder::{Dispatcher, SystemMouseCursorKind, ViewId as WaftViewId};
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
    SetCursor(WaftViewId, SystemMouseCursorKind),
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

struct DispatcherWaker(Arc<dyn Dispatcher>);

impl Wake for DispatcherWaker {
    fn wake(self: Arc<Self>) {
        self.0.wake_now();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.wake_now();
    }
}

/// Polls main-thread `!Send` futures (clipboard, file dialogs) on each `EmbedderClient::wake`.
pub(crate) struct MainTasks {
    waker: Waker,
    tasks: Vec<Pin<Box<dyn Future<Output = ()>>>>,
}

impl MainTasks {
    pub(crate) fn new(dispatcher: Arc<dyn Dispatcher>) -> Self {
        Self {
            waker: Waker::from(Arc::new(DispatcherWaker(dispatcher))),
            tasks: Vec::new(),
        }
    }

    pub(crate) fn spawn(&mut self, fut: impl Future<Output = ()> + 'static) {
        let mut pinned: Pin<Box<dyn Future<Output = ()>>> = Box::pin(fut);
        let mut cx = Context::from_waker(&self.waker);
        if matches!(pinned.as_mut().poll(&mut cx), Poll::Pending) {
            self.tasks.push(pinned);
        }
    }

    pub(crate) fn poll_all(&mut self) {
        let mut cx = Context::from_waker(&self.waker);
        let mut i = 0;
        while i < self.tasks.len() {
            if matches!(self.tasks[i].as_mut().poll(&mut cx), Poll::Ready(())) {
                drop(self.tasks.swap_remove(i));
            } else {
                i += 1;
            }
        }
    }
}
