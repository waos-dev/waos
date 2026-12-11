//! Self-contained `WaftClipboard` (`waos_cap_clipboard::Clipboard`) bridging async guest calls
//! onto `waft-embedder`'s main-thread `Clipboard` and `ServicesBinding` change notifications.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot, watch};
use waft::{App, ListenableObject, Listener};
use waft_embedder::{
    ClipboardError as WaftClipboardError, ClipboardItem as WaftClipboardItem,
    Content as WaftContent, CopyOptions as WaftCopyOptions, DataTransferItem, FileSink, URI_LIST,
};
use waft_services::ServicesBinding;
use waos_cap_clipboard::{
    Clipboard, CopyOptions, DataContent, DataDraft, DataItem, DataRequest, DraftFile,
    ExternalTarget, TransferError,
};

enum ClipboardCmd {
    ListItems {
        reply: oneshot::Sender<Vec<Arc<dyn DataItem>>>,
    },
    ReadItem {
        id: u64,
        mime: String,
        reply: oneshot::Sender<Result<Vec<u8>, TransferError>>,
    },
    DropItem(u64),
    Write {
        items: Vec<DataDraft>,
        options: CopyOptions,
        reply: oneshot::Sender<Result<(), TransferError>>,
    },
}

/// Host `Clipboard` capability owning its own main-thread actor loop and change listener.
pub struct WaftClipboard {
    tx: mpsc::UnboundedSender<ClipboardCmd>,
    changes_tx: watch::Sender<u64>,
}

impl WaftClipboard {
    /// Starts the clipboard actor on `app` and subscribes to `ServicesBinding`'s clipboard changes.
    pub fn start(app: &mut App) -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (changes_tx, _) = watch::channel(0u64);
        let clipboard = Arc::new(Self {
            tx: tx.clone(),
            changes_tx,
        });

        let cb_notifier = ServicesBinding::instance(app).clipboard(app);
        let changes_for_listener = clipboard.changes_tx.clone();
        cb_notifier.add_listener(
            app,
            Listener::new(move |_| changes_for_listener.send_modify(|rev| *rev += 1)),
        );

        let main_store = MainClipboard::new();
        app.spawn(async move |cx| {
            while let Some(cmd) = rx.recv().await {
                cx.update(|app| match cmd {
                    ClipboardCmd::ListItems { reply } => {
                        main_store.list_items(app, tx.clone(), reply);
                    }
                    ClipboardCmd::ReadItem { id, mime, reply } => {
                        main_store.read_item(app, id, mime, reply);
                    }
                    ClipboardCmd::DropItem(id) => main_store.drop_item(id),
                    ClipboardCmd::Write {
                        items,
                        options,
                        reply,
                    } => main_store.write(app, items, options, reply),
                });
            }
        });

        clipboard
    }
}

#[async_trait]
impl Clipboard for WaftClipboard {
    async fn items(&self) -> Vec<Arc<dyn DataItem>> {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(ClipboardCmd::ListItems { reply }).is_err() {
            return Vec::new();
        }
        rx.await.unwrap_or_default()
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes_tx.subscribe()
    }

    async fn write(
        &self,
        items: Vec<DataDraft>,
        options: CopyOptions,
    ) -> Result<(), TransferError> {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(ClipboardCmd::Write {
                items,
                options,
                reply,
            })
            .is_err()
        {
            return Err(TransferError::Failed("desktop host closed".to_owned()));
        }
        rx.await
            .unwrap_or_else(|_| Err(TransferError::Failed("desktop host closed".to_owned())))
    }

    async fn flush(&self) {}
}

struct RemoteClipboardItem {
    id: u64,
    types: Vec<String>,
    tx: mpsc::UnboundedSender<ClipboardCmd>,
}

#[async_trait]
impl DataItem for RemoteClipboardItem {
    fn types(&self) -> Vec<String> {
        self.types.clone()
    }

    fn has_file(&self) -> bool {
        self.types.iter().any(|t| t == URI_LIST)
    }

    async fn read(&self, mime: &str) -> Result<Vec<u8>, TransferError> {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(ClipboardCmd::ReadItem {
                id: self.id,
                mime: mime.to_owned(),
                reply,
            })
            .is_err()
        {
            return Err(TransferError::Failed("desktop host closed".to_owned()));
        }
        rx.await
            .unwrap_or_else(|_| Err(TransferError::Failed("desktop host closed".to_owned())))
    }

    async fn open_file(&self) -> Result<ExternalTarget, TransferError> {
        if !self.has_file() {
            return Err(TransferError::NotFound);
        }
        let bytes = self.read(URI_LIST).await?;
        let text = String::from_utf8(bytes)
            .map_err(|e| TransferError::Failed(format!("invalid UTF-8 in text/uri-list: {e}")))?;
        let uri = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .ok_or(TransferError::NotFound)?;
        let path = file_uri_to_path(uri).ok_or(TransferError::Unsupported)?;
        let opened = if path.is_dir() {
            ExternalTarget::host_dir(&path, false)
        } else {
            ExternalTarget::host_file(&path, false)
        };
        opened.map_err(|e| TransferError::Failed(format!("failed to open pasted file: {e}")))
    }
}

impl Drop for RemoteClipboardItem {
    fn drop(&mut self) {
        let _ = self.tx.send(ClipboardCmd::DropItem(self.id));
    }
}

struct PromiseReplyState {
    chunks: Vec<u8>,
    reply: Option<oneshot::Sender<Option<Vec<u8>>>>,
}

struct PromiseRequest {
    state: Mutex<PromiseReplyState>,
}

impl PromiseRequest {
    fn new(reply: oneshot::Sender<Option<Vec<u8>>>) -> Self {
        Self {
            state: Mutex::new(PromiseReplyState {
                chunks: Vec::new(),
                reply: Some(reply),
            }),
        }
    }
}

impl DataRequest for PromiseRequest {
    fn provide_bytes(&self, bytes: Vec<u8>) {
        if let Some(tx) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reply
            .take()
        {
            let _ = tx.send(Some(bytes));
        }
    }

    fn push_chunk(&self, chunk: Vec<u8>) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.reply.is_none() {
            return false;
        }
        st.chunks.extend_from_slice(&chunk);
        true
    }

    fn finish_stream(&self, result: Result<(), String>) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = st.reply.take() {
            let payload = result.ok().map(|()| std::mem::take(&mut st.chunks));
            let _ = tx.send(payload);
        }
    }

    fn fail(&self, _reason: String) {
        if let Some(tx) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reply
            .take()
        {
            let _ = tx.send(None);
        }
    }
}

enum FileChunk {
    Data(Vec<u8>),
    Done(Result<(), String>),
}

struct FilePromiseRequest {
    tx: Mutex<Option<mpsc::UnboundedSender<FileChunk>>>,
}

impl FilePromiseRequest {
    fn new(tx: mpsc::UnboundedSender<FileChunk>) -> Self {
        Self {
            tx: Mutex::new(Some(tx)),
        }
    }
}

impl DataRequest for FilePromiseRequest {
    fn provide_bytes(&self, bytes: Vec<u8>) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(FileChunk::Data(bytes));
            let _ = tx.send(FileChunk::Done(Ok(())));
        }
    }

    fn push_chunk(&self, chunk: Vec<u8>) -> bool {
        let guard = self.tx.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_ref() {
            Some(tx) => tx.send(FileChunk::Data(chunk)).is_ok(),
            None => false,
        }
    }

    fn finish_stream(&self, result: Result<(), String>) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(FileChunk::Done(result));
        }
    }

    fn fail(&self, reason: String) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(FileChunk::Done(Err(reason)));
        }
    }
}

struct MainClipboardStore {
    next_id: u64,
    items: HashMap<u64, Box<dyn DataTransferItem>>,
}

/// Main-thread owner of listed `!Send` `waft_embedder::DataTransferItem` handles.
struct MainClipboard {
    store: Rc<RefCell<MainClipboardStore>>,
}

impl MainClipboard {
    fn new() -> Self {
        Self {
            store: Rc::new(RefCell::new(MainClipboardStore {
                next_id: 1,
                items: HashMap::new(),
            })),
        }
    }

    fn list_items(
        &self,
        app: &mut App,
        tx: mpsc::UnboundedSender<ClipboardCmd>,
        reply: oneshot::Sender<Vec<Arc<dyn DataItem>>>,
    ) {
        let platform = app.platform();
        let Some(cb) = platform.clipboard() else {
            let _ = reply.send(Vec::new());
            return;
        };
        let fut = cb.items();
        let store = Rc::clone(&self.store);
        app.spawn(async move |_cx| {
            let raw_items = fut.await;
            let mut st = store.borrow_mut();
            let mut out = Vec::with_capacity(raw_items.len());
            for raw in raw_items {
                let id = st.next_id;
                st.next_id += 1;
                let types = raw.types().to_vec();
                st.items.insert(id, raw);
                out.push(Arc::new(RemoteClipboardItem {
                    id,
                    types,
                    tx: tx.clone(),
                }) as Arc<dyn DataItem>);
            }
            let _ = reply.send(out);
        });
    }

    fn read_item(
        &self,
        app: &mut App,
        id: u64,
        mime: String,
        reply: oneshot::Sender<Result<Vec<u8>, TransferError>>,
    ) {
        let fut = {
            let st = self.store.borrow();
            let Some(item) = st.items.get(&id) else {
                let _ = reply.send(Err(TransferError::Changed));
                return;
            };
            item.read(&mime)
        };
        app.spawn(async move |_cx| {
            let _ = reply.send(fut.await.map_err(from_waft_error));
        });
    }

    fn drop_item(&self, id: u64) {
        self.store.borrow_mut().items.remove(&id);
    }

    fn write(
        &self,
        app: &mut App,
        items: Vec<DataDraft>,
        options: CopyOptions,
        reply: oneshot::Sender<Result<(), TransferError>>,
    ) {
        let platform = app.platform();
        let Some(cb) = platform.clipboard() else {
            let _ = reply.send(Err(TransferError::Unsupported));
            return;
        };
        let waft_items = items.into_iter().map(to_waft_item).collect();
        let waft_opts = to_waft_options(options);
        let fut = cb.write(waft_items, waft_opts);
        app.spawn(async move |_cx| {
            let _ = reply.send(fut.await.map_err(from_waft_error));
        });
    }
}

fn to_waft_item(draft: DataDraft) -> WaftClipboardItem {
    let mut representations: Vec<(String, WaftContent)> = draft
        .representations
        .into_iter()
        .map(|(mime, content)| (mime, to_waft_content(content)))
        .collect();
    if let Some(file) = draft.file {
        representations.push((URI_LIST.to_owned(), to_waft_file(file)));
    }
    WaftClipboardItem { representations }
}

fn to_waft_content(content: DataContent) -> WaftContent {
    match content {
        DataContent::Data(bytes) => WaftContent::Data(bytes),
        DataContent::Promise(tx) => WaftContent::Promise(Rc::new(move || {
            let (reply_tx, reply_rx) = oneshot::channel();
            let req = Arc::new(PromiseRequest::new(reply_tx));
            let sent = tx.send(req).is_ok();
            Box::pin(async move {
                if !sent {
                    return None;
                }
                reply_rx.await.ok().flatten()
            })
        })),
    }
}

fn to_waft_file(file: DraftFile) -> WaftContent {
    match file {
        DraftFile::Existing(path) => WaftContent::File(PathBuf::from(path)),
        DraftFile::Promised { name, requests } => WaftContent::FilePromise {
            name,
            produce: Rc::new(move |mut sink: Box<dyn FileSink>| {
                let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel();
                let req = Arc::new(FilePromiseRequest::new(chunk_tx));
                let sent = requests.send(req).is_ok();
                Box::pin(async move {
                    if !sent {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "file promise producer closed",
                        ));
                    }
                    while let Some(chunk) = chunk_rx.recv().await {
                        match chunk {
                            FileChunk::Data(bytes) => sink.write(&bytes).await?,
                            FileChunk::Done(Ok(())) => return Ok(()),
                            FileChunk::Done(Err(msg)) => return Err(io::Error::other(msg)),
                        }
                    }
                    Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "file promise request dropped before completion",
                    ))
                })
            }),
        },
    }
}

fn to_waft_options(opts: CopyOptions) -> WaftCopyOptions {
    let mut out = WaftCopyOptions::new()
        .sensitive(opts.sensitive)
        .this_device_only(opts.this_device_only);
    if let Some(duration) = opts.expires_after {
        out = out.expires_after(duration);
    }
    out
}

fn from_waft_error(err: WaftClipboardError) -> TransferError {
    match err {
        WaftClipboardError::Changed => TransferError::Changed,
        WaftClipboardError::NotFound => TransferError::NotFound,
        WaftClipboardError::Denied => TransferError::Denied,
        WaftClipboardError::Unsupported => TransferError::Unsupported,
        WaftClipboardError::Failed(msg) => TransferError::Failed(msg),
    }
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file://localhost")
        .or_else(|| uri.strip_prefix("file://"))?;
    let decoded = percent_decode(rest)?;
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
