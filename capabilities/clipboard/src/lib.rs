//! Runner-agnostic system clipboard capability (`waos-cap-clipboard`).
//!
//! Built on top of `waos-cap-data-transfer` (`DataDraft`, `DataItem`, `DataRequest`,
//! `TransferredEntry`, `TransferError`), adding:
//! - Separate read (`/svc/clipboard.read`) and write (`/svc/clipboard.write`) capabilities with
//!   live `RevokeGate` revocation.
//! - `CopyOptions`, one-shot user-gesture `CopyRequest` / `Paste` handles, and `SimulatedClipboard`.

mod handle;
mod simulated;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;
pub use waos_cap_data_transfer::{
    DataContent, DataDraft, DataItem, DataItemHandle, DataRequest, DataRequestHandle, DraftFile,
    ExternalTarget, MountedEntry, PromiseReceiver, PromiseSender, TransferError,
};
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate};

pub use handle::{ClipboardReadHandle, ClipboardWriteHandle, CopyRequestHandle, PasteHandle};
pub use simulated::SimulatedClipboard;

/// Permission capability identifier for reading and watching the clipboard (`/svc/clipboard.read`).
pub const CAP_CLIPBOARD_READ: &str = "clipboard.read";

/// Permission capability identifier for writing the clipboard (`/svc/clipboard.write`).
pub const CAP_CLIPBOARD_WRITE: &str = "clipboard.write";

/// How a clipboard write should be handled by the host platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CopyOptions {
    /// Conceal from previews, clipboard history, and sync (e.g. passwords).
    pub sensitive: bool,
    /// Keep off other devices' clipboards (e.g. Universal Clipboard).
    pub this_device_only: bool,
    /// Clear after this duration if still current on the clipboard.
    pub expires_after: Option<Duration>,
}

/// One-shot user-gesture copy/cut capability (delivered from a view's system Copy/Cut command).
#[async_trait]
pub trait CopyRequest: Send + Sync + 'static {
    async fn write(&self, items: Vec<DataDraft>, options: CopyOptions)
    -> Result<(), TransferError>;
}

/// One-shot user-gesture paste snapshot (delivered from a view's system Paste command).
pub trait Paste: Send + Sync + 'static {
    fn items(&self) -> Vec<Arc<dyn DataItem>>;
}

/// Underlying clipboard implementation (host OS or `SimulatedClipboard`).
#[async_trait]
pub trait Clipboard: Send + Sync + 'static {
    async fn items(&self) -> Vec<Arc<dyn DataItem>>;
    fn subscribe_changes(&self) -> watch::Receiver<u64>;
    async fn write(&self, items: Vec<DataDraft>, options: CopyOptions)
    -> Result<(), TransferError>;
    async fn flush(&self);
}

/// `CapabilityProvider` granting read/watch access at `/svc/clipboard.read`.
pub struct ClipboardReadProvider {
    clipboard: Arc<dyn Clipboard>,
}

impl ClipboardReadProvider {
    pub fn new(clipboard: Arc<dyn Clipboard>) -> Self {
        Self { clipboard }
    }
}

#[async_trait]
impl CapabilityProvider for ClipboardReadProvider {
    fn capability(&self) -> &str {
        CAP_CLIPBOARD_READ
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(ClipboardReadHandle::new(
            self.clipboard.clone(),
            gate.token(),
        ));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_CLIPBOARD_READ), handle)
            .with_revoke(gate))
    }
}

/// `CapabilityProvider` granting write/flush access at `/svc/clipboard.write`.
pub struct ClipboardWriteProvider {
    clipboard: Arc<dyn Clipboard>,
}

impl ClipboardWriteProvider {
    pub fn new(clipboard: Arc<dyn Clipboard>) -> Self {
        Self { clipboard }
    }
}

#[async_trait]
impl CapabilityProvider for ClipboardWriteProvider {
    fn capability(&self) -> &str {
        CAP_CLIPBOARD_WRITE
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(ClipboardWriteHandle::new(
            self.clipboard.clone(),
            gate.token(),
        ));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_CLIPBOARD_WRITE), handle)
            .with_revoke(gate))
    }
}
