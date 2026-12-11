//! Runner-agnostic user-mediated file and folder picker capability (`waos-cap-file-picker`).
//!
//! Models a capability-OS powerbox: the guest asks the user to choose external files, a folder,
//! or a save target; the host mounts the approved target into the calling process's `Namespace`
//! (full `Directory` for folders, `SingleFileDir` for single files) and returns `PickedEntry`.

mod handle;
mod simulated;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_cap_views::ViewId;
use waos_kernel::{Namespace, RevokeGate};

pub use handle::FilePickerHandle;
pub use simulated::SimulatedFilePicker;

/// Permission capability identifier bound at `/svc/file-picker`.
pub const CAP_FILE_PICKER: &str = "file-picker";

/// File type filter offered by a picker panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileType {
    pub label: String,
    /// File extensions without leading dot (e.g. `"flac"`, `"mp3"`).
    pub extensions: Vec<String>,
    pub mime_types: Vec<String>,
}

/// Options for `open_file` and `open_files`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenOptions {
    pub types: Vec<FileType>,
    pub initial_folder: Option<String>,
    pub confirm_label: Option<String>,
    pub writable: bool,
}

/// Options for `open_folder`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderOptions {
    pub initial_folder: Option<String>,
    pub confirm_label: Option<String>,
    pub writable: bool,
}

/// Options for `save_file`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveOptions {
    pub types: Vec<FileType>,
    pub initial_folder: Option<String>,
    pub suggested_name: Option<String>,
    pub confirm_label: Option<String>,
}

/// A user-selected file or folder mounted into the calling process's namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedEntry {
    pub path: String,
    pub display_name: String,
    pub is_directory: bool,
}

/// Why a file-picker request failed. User cancellation returns `Ok(None)` / `Ok(vec![])`, not an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerError {
    /// Permission was not granted or was revoked.
    Denied,
    /// Host platform has no file picker.
    Unsupported,
    /// Host picker failed to show or mount the selection.
    Failed(String),
}

impl fmt::Display for PickerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PickerError::Denied => f.write_str("file picker access denied"),
            PickerError::Unsupported => f.write_str("file picker unsupported"),
            PickerError::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PickerError {}

/// Underlying file-picker implementation (host OS or `SimulatedFilePicker`).
///
/// Each method receives the calling process's `Namespace` so the host mounts approved files or
/// directories directly into that process's namespace before returning `PickedEntry`.
#[async_trait]
pub trait FilePicker: Send + Sync + 'static {
    async fn open_file(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Option<PickedEntry>, PickerError>;

    async fn open_files(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<PickedEntry>, PickerError>;

    async fn open_folder(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<PickedEntry>, PickerError>;

    async fn save_file(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> Result<Option<PickedEntry>, PickerError>;
}

/// `CapabilityProvider` granting file-picker access at `/svc/file-picker`.
pub struct FilePickerProvider {
    picker: Arc<dyn FilePicker>,
}

impl FilePickerProvider {
    pub fn new(picker: Arc<dyn FilePicker>) -> Self {
        Self { picker }
    }
}

#[async_trait]
impl CapabilityProvider for FilePickerProvider {
    fn capability(&self) -> &str {
        CAP_FILE_PICKER
    }

    async fn grant(&self, _request: &PermissionRequest) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(FilePickerHandle::new(self.picker.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_FILE_PICKER), handle)
            .with_revoke(gate))
    }
}
