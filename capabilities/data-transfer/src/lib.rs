//! Runner-agnostic data-transfer primitives (`waos-cap-data-transfer`).
//!
//! Shared by `waos-cap-clipboard` and future `waos-cap-views` drag-and-drop:
//! - `DataItem` / `DataItemHandle`: multiple MIME byte representations plus optional file/directory
//!   reference (`has_file()` + explicit `open_file()` returning `TransferredEntry`).
//! - `DataDraft`: multi-MIME builder (same-MIME overwrites drop prior promise channels) with
//!   immediate bytes (`Data`), per-representation delayed rendering (`Promise`), existing file
//!   references (`add_file`), and promised files (`add_file_promise`).
//! - `DataRequest` / `DataRequestHandle`: delayed-rendering request supporting one-shot bytes,
//!   chunked streaming, or explicit failure.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc;
use waos_kernel::RevokeToken;

/// A file or directory received via clipboard or drag-and-drop, mounted read-only into the
/// process namespace when `DataItem::open_file` is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferredEntry {
    pub path: String,
    pub display_name: String,
    pub is_directory: bool,
}

/// Sender delivering delayed-rendering paste/drop/flush requests for one promised representation.
pub type PromiseSender = mpsc::UnboundedSender<Arc<dyn DataRequest>>;

/// Receiver on which the writer handles delayed-rendering requests for one promised representation.
pub type PromiseReceiver = mpsc::UnboundedReceiver<Arc<dyn DataRequest>>;

/// One MIME representation's payload when writing an item.
pub enum DataContent {
    /// Raw bytes provided immediately.
    Data(Vec<u8>),
    /// Produced on demand when pasted, dropped, or flushed; host drops sender once replaced.
    Promise(PromiseSender),
}

impl fmt::Debug for DataContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DataContent::Data(bytes) => f.debug_tuple("Data").field(&bytes.len()).finish(),
            DataContent::Promise(_) => f.write_str("Promise"),
        }
    }
}

/// Optional file or promised-file attachment on a `DataDraft`.
pub enum DraftFile {
    /// Existing file or directory by its guest path.
    Existing(String),
    /// Promised file created only when pasted or dropped.
    Promised {
        name: String,
        requests: PromiseSender,
    },
}

impl fmt::Debug for DraftFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DraftFile::Existing(path) => f.debug_tuple("Existing").field(path).finish(),
            DraftFile::Promised { name, .. } => {
                f.debug_struct("Promised").field("name", name).finish()
            }
        }
    }
}

/// Builder payload for one item being written to the clipboard or dragged out.
#[derive(Debug, Default)]
pub struct DataDraft {
    pub representations: Vec<(String, DataContent)>,
    pub file: Option<DraftFile>,
}

impl DataDraft {
    pub fn new() -> Self {
        Self::default()
    }

    fn set_representation(&mut self, mime: String, content: DataContent) {
        if let Some((_, existing)) = self.representations.iter_mut().find(|(m, _)| *m == mime) {
            *existing = content;
        } else {
            self.representations.push((mime, content));
        }
    }

    /// Sets immediate bytes for `mime`, replacing any prior entry for the same `mime`.
    pub fn add_data(&mut self, mime: impl Into<String>, bytes: Vec<u8>) {
        self.set_representation(mime.into(), DataContent::Data(bytes));
    }

    /// Sets a delayed-rendering promise for `mime`, replacing any prior entry for the same `mime`.
    pub fn add_promise(&mut self, mime: impl Into<String>) -> PromiseReceiver {
        let (tx, rx) = mpsc::unbounded_channel();
        self.set_representation(mime.into(), DataContent::Promise(tx));
        rx
    }

    /// Attaches an existing file or directory by its guest path.
    pub fn add_file(&mut self, path: impl Into<String>) {
        self.file = Some(DraftFile::Existing(path.into()));
    }

    /// Attaches a promised file created on demand when pasted or dropped.
    pub fn add_file_promise(&mut self, name: impl Into<String>) -> PromiseReceiver {
        let (tx, rx) = mpsc::unbounded_channel();
        self.file = Some(DraftFile::Promised {
            name: name.into(),
            requests: tx,
        });
        rx
    }
}

/// Why a clipboard or drag-and-drop operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferError {
    /// The clipboard changed since this item was listed, or the drop ended.
    Changed,
    /// The item does not offer the requested MIME type or file reference.
    NotFound,
    /// Permission was not granted, was revoked, or the drag has not been dropped yet.
    Denied,
    /// The host platform does not support the requested form.
    Unsupported,
    /// Host or producer failure.
    Failed(String),
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransferError::Changed => f.write_str("transfer item is no longer valid"),
            TransferError::NotFound => f.write_str("requested representation or file not found"),
            TransferError::Denied => f.write_str("data transfer access denied"),
            TransferError::Unsupported => f.write_str("data transfer form unsupported"),
            TransferError::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for TransferError {}

/// One snapshot item on the clipboard or in a drag-and-drop operation.
#[async_trait]
pub trait DataItem: Send + Sync + 'static {
    fn types(&self) -> Vec<String>;
    fn has_file(&self) -> bool {
        false
    }
    async fn read(&self, mime: &str) -> Result<Vec<u8>, TransferError>;
    async fn open_file(&self) -> Result<TransferredEntry, TransferError> {
        Err(TransferError::NotFound)
    }
}

/// A host request asking the writer to produce one promised representation or promised file.
pub trait DataRequest: Send + Sync + 'static {
    /// Supplies the complete payload in one buffer.
    fn provide_bytes(&self, bytes: Vec<u8>);
    /// Appends one chunk from a streaming producer (`provide-stream`).
    fn push_chunk(&self, chunk: Vec<u8>) -> bool;
    /// Completes a streaming producer with `Ok(())` or an error message.
    fn finish_stream(&self, result: Result<(), String>);
    /// Fails the request immediately with `reason`.
    fn fail(&self, reason: String);
}

/// Revocable handle to a listed clipboard or drag-and-drop item.
#[derive(Clone)]
pub struct DataItemHandle {
    inner: Arc<dyn DataItem>,
    revoke: RevokeToken,
}

impl DataItemHandle {
    pub fn new(inner: Arc<dyn DataItem>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn types(&self) -> Vec<String> {
        if self.revoke.is_revoked() {
            Vec::new()
        } else {
            self.inner.types()
        }
    }

    pub fn has_file(&self) -> bool {
        !self.revoke.is_revoked() && self.inner.has_file()
    }

    pub async fn read(&self, mime: &str) -> Result<Vec<u8>, TransferError> {
        if self.revoke.is_revoked() {
            return Err(TransferError::Denied);
        }
        let data = self.inner.read(mime).await?;
        if self.revoke.is_revoked() {
            return Err(TransferError::Denied);
        }
        Ok(data)
    }

    pub async fn open_file(&self) -> Result<TransferredEntry, TransferError> {
        if self.revoke.is_revoked() {
            return Err(TransferError::Denied);
        }
        let entry = self.inner.open_file().await?;
        if self.revoke.is_revoked() {
            return Err(TransferError::Denied);
        }
        Ok(entry)
    }
}

/// Revocable handle to a delayed-rendering request.
#[derive(Clone)]
pub struct DataRequestHandle {
    inner: Arc<dyn DataRequest>,
    revoke: RevokeToken,
}

impl DataRequestHandle {
    pub fn new(inner: Arc<dyn DataRequest>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn provide_bytes(&self, bytes: Vec<u8>) {
        if !self.revoke.is_revoked() {
            self.inner.provide_bytes(bytes);
        }
    }

    pub fn push_chunk(&self, chunk: Vec<u8>) -> bool {
        !self.revoke.is_revoked() && self.inner.push_chunk(chunk)
    }

    pub fn finish_stream(&self, result: Result<(), String>) {
        if self.revoke.is_revoked() {
            self.inner.fail("data transfer revoked".to_owned());
        } else {
            self.inner.finish_stream(result);
        }
    }

    pub fn fail(&self, reason: String) {
        self.inner.fail(reason);
    }
}
