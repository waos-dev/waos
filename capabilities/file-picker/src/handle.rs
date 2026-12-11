//! Live-revocable capability handle for `FilePicker`.

use std::sync::Arc;

use waos_cap_files::ExternalTarget;
use waos_cap_views::ViewId;
use waos_kernel::RevokeToken;

use crate::{FilePicker, FolderOptions, OpenOptions, PickerError, SaveOptions};

/// Capability handle bound at `/svc/file-picker`.
#[derive(Clone)]
pub struct FilePickerHandle {
    inner: Arc<dyn FilePicker>,
    revoke: RevokeToken,
}

impl FilePickerHandle {
    pub fn new(inner: Arc<dyn FilePicker>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    fn check_live(&self) -> Result<(), PickerError> {
        if self.revoke.is_revoked() {
            Err(PickerError::Denied)
        } else {
            Ok(())
        }
    }

    pub async fn open_file(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        self.check_live()?;
        let res = self.inner.open_file(parent, options).await?;
        self.check_live()?;
        Ok(res)
    }

    pub async fn open_files(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<ExternalTarget>, PickerError> {
        self.check_live()?;
        let res = self.inner.open_files(parent, options).await?;
        self.check_live()?;
        Ok(res)
    }

    pub async fn open_folder(
        &self,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        self.check_live()?;
        let res = self.inner.open_folder(parent, options).await?;
        self.check_live()?;
        Ok(res)
    }

    pub async fn save_file(
        &self,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        self.check_live()?;
        let res = self.inner.save_file(parent, options).await?;
        self.check_live()?;
        Ok(res)
    }
}
