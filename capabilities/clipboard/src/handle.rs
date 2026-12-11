//! Live-revocable capability handles for clipboard operations.

use std::sync::Arc;

use waos_cap_data_transfer::{DataDraft, DataItemHandle, TransferError};
use waos_kernel::{RevokeToken, WatchStream};

use crate::{Clipboard, CopyOptions, CopyRequest, Paste};

/// Capability handle bound at `/svc/clipboard.read`.
#[derive(Clone)]
pub struct ClipboardReadHandle {
    inner: Arc<dyn Clipboard>,
    revoke: RevokeToken,
}

impl ClipboardReadHandle {
    pub fn new(inner: Arc<dyn Clipboard>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    fn check_live(&self) -> Result<(), TransferError> {
        if self.revoke.is_revoked() {
            Err(TransferError::Denied)
        } else {
            Ok(())
        }
    }

    pub async fn items(&self) -> Result<Vec<DataItemHandle>, TransferError> {
        self.check_live()?;
        let items = self.inner.items().await;
        self.check_live()?;
        Ok(items
            .into_iter()
            .map(|item| DataItemHandle::new(item, self.revoke.clone()))
            .collect())
    }

    pub fn subscribe_changes(&self) -> Result<WatchStream, TransferError> {
        self.check_live()?;
        Ok(self.revoke.watch(self.inner.subscribe_changes()))
    }
}

/// Capability handle bound at `/svc/clipboard.write`.
#[derive(Clone)]
pub struct ClipboardWriteHandle {
    inner: Arc<dyn Clipboard>,
    revoke: RevokeToken,
}

impl ClipboardWriteHandle {
    pub fn new(inner: Arc<dyn Clipboard>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    fn check_live(&self) -> Result<(), TransferError> {
        if self.revoke.is_revoked() {
            Err(TransferError::Denied)
        } else {
            Ok(())
        }
    }

    pub async fn write(
        &self,
        items: Vec<DataDraft>,
        options: CopyOptions,
    ) -> Result<(), TransferError> {
        self.check_live()?;
        self.inner.write(items, options).await?;
        self.check_live()
    }

    pub async fn flush(&self) -> Result<(), TransferError> {
        self.check_live()?;
        self.inner.flush().await;
        Ok(())
    }
}

/// One-shot user-gesture copy/cut capability handle.
#[derive(Clone)]
pub struct CopyRequestHandle {
    inner: Arc<dyn CopyRequest>,
    revoke: RevokeToken,
}

impl CopyRequestHandle {
    pub fn new(inner: Arc<dyn CopyRequest>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub async fn write(
        &self,
        items: Vec<DataDraft>,
        options: CopyOptions,
    ) -> Result<(), TransferError> {
        if self.revoke.is_revoked() {
            return Err(TransferError::Denied);
        }
        self.inner.write(items, options).await
    }
}

/// One-shot user-gesture paste snapshot handle.
#[derive(Clone)]
pub struct PasteHandle {
    inner: Arc<dyn Paste>,
    revoke: RevokeToken,
}

impl PasteHandle {
    pub fn new(inner: Arc<dyn Paste>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn items(&self) -> Vec<DataItemHandle> {
        if self.revoke.is_revoked() {
            return Vec::new();
        }
        self.inner
            .items()
            .into_iter()
            .map(|item| DataItemHandle::new(item, self.revoke.clone()))
            .collect()
    }
}
