//! `WaftFilePicker` (`waos_cap_file_picker::FilePicker`) bridging async guest calls onto
//! `waft-embedder`'s main-thread `FileDialogs` and returning [`ExternalTarget`]s.

use std::path::PathBuf;

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft::App;
use waft_embedder::{
    FileDialogError as WaftDialogError, FileType as WaftFileType,
    FolderOptions as WaftFolderOptions, OpenOptions as WaftOpenOptions, PickedFile, PickedFolder,
    SaveOptions as WaftSaveOptions, ViewId as WaftViewId,
};
use waos_cap_file_picker::{
    ExternalTarget, FilePicker, FileType, FolderOptions, OpenOptions, PickerError, SaveOptions,
};
use waos_cap_views::ViewId;

use super::commands::{MainBridge, MainCmd};

/// Host `FilePicker` capability driven by `DesktopClient`.
pub struct WaftFilePicker {
    bridge: MainBridge,
}

impl WaftFilePicker {
    pub(crate) fn new(bridge: MainBridge) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl FilePicker for WaftFilePicker {
    async fn open_file(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let writable = options.writable;
        let (reply, rx) = oneshot::channel();
        if !self.bridge.send(MainCmd::PickOpenFile {
            parent: parent.map(|id| WaftViewId(id.raw())),
            options,
            reply,
        }) {
            return Err(PickerError::Failed("desktop host closed".to_owned()));
        }
        let picked = rx
            .await
            .unwrap_or_else(|_| Err(PickerError::Failed("desktop host closed".to_owned())))?;
        picked
            .map(|path| {
                ExternalTarget::host_file(path, writable)
                    .map_err(|e| PickerError::Failed(format!("failed to open picked file: {e}")))
            })
            .transpose()
    }

    async fn open_files(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<ExternalTarget>, PickerError> {
        let writable = options.writable;
        let (reply, rx) = oneshot::channel();
        if !self.bridge.send(MainCmd::PickOpenFiles {
            parent: parent.map(|id| WaftViewId(id.raw())),
            options,
            reply,
        }) {
            return Err(PickerError::Failed("desktop host closed".to_owned()));
        }
        let picked = rx
            .await
            .unwrap_or_else(|_| Err(PickerError::Failed("desktop host closed".to_owned())))?;
        picked
            .into_iter()
            .map(|path| {
                ExternalTarget::host_file(path, writable)
                    .map_err(|e| PickerError::Failed(format!("failed to open picked file: {e}")))
            })
            .collect()
    }

    async fn open_folder(
        &self,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let writable = options.writable;
        let (reply, rx) = oneshot::channel();
        if !self.bridge.send(MainCmd::PickOpenFolder {
            parent: parent.map(|id| WaftViewId(id.raw())),
            options,
            reply,
        }) {
            return Err(PickerError::Failed("desktop host closed".to_owned()));
        }
        let picked = rx
            .await
            .unwrap_or_else(|_| Err(PickerError::Failed("desktop host closed".to_owned())))?;
        picked
            .map(|path| {
                ExternalTarget::host_dir(path, writable)
                    .map_err(|e| PickerError::Failed(format!("failed to open picked folder: {e}")))
            })
            .transpose()
    }

    async fn save_file(
        &self,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let (reply, rx) = oneshot::channel();
        if !self.bridge.send(MainCmd::PickSaveFile {
            parent: parent.map(|id| WaftViewId(id.raw())),
            options,
            reply,
        }) {
            return Err(PickerError::Failed("desktop host closed".to_owned()));
        }
        let picked = rx
            .await
            .unwrap_or_else(|_| Err(PickerError::Failed("desktop host closed".to_owned())))?;
        picked
            .map(|path| {
                ExternalTarget::host_file(path, true)
                    .map_err(|e| PickerError::Failed(format!("failed to open save target: {e}")))
            })
            .transpose()
    }
}

/// Main-thread driver forwarding file-picker commands to `waft-embedder::FileDialogs`.
pub(crate) struct MainFilePicker;

impl MainFilePicker {
    pub(crate) fn open_file(
        app: &mut App,
        parent: Option<WaftViewId>,
        options: OpenOptions,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    ) {
        let platform = app.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.open_file(parent, to_waft_open_options(options));
        app.spawn(async move |_cx| {
            let res = match fut.await {
                Ok(Some(file)) => file_to_path(file).map(Some),
                Ok(None) => Ok(None),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }

    pub(crate) fn open_files(
        app: &mut App,
        parent: Option<WaftViewId>,
        options: OpenOptions,
        reply: oneshot::Sender<Result<Vec<PathBuf>, PickerError>>,
    ) {
        let platform = app.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.open_files(parent, to_waft_open_options(options));
        app.spawn(async move |_cx| {
            let res = match fut.await {
                Ok(files) => files.into_iter().map(file_to_path).collect(),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }

    pub(crate) fn open_folder(
        app: &mut App,
        parent: Option<WaftViewId>,
        options: FolderOptions,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    ) {
        let platform = app.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.open_folder(parent, to_waft_folder_options(options));
        app.spawn(async move |_cx| {
            let res = match fut.await {
                Ok(Some(folder)) => folder_to_path(folder).map(Some),
                Ok(None) => Ok(None),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }

    pub(crate) fn save_file(
        app: &mut App,
        parent: Option<WaftViewId>,
        options: SaveOptions,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    ) {
        let platform = app.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.save_file(parent, to_waft_save_options(options));
        app.spawn(async move |_cx| {
            let res = match fut.await {
                Ok(Some(file)) => file_to_path(file).map(Some),
                Ok(None) => Ok(None),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }
}

fn file_to_path(file: PickedFile) -> Result<PathBuf, PickerError> {
    match file {
        PickedFile::Path(path) => Ok(path),
        PickedFile::Handle(_) | PickedFile::Stream(_) => Err(PickerError::Unsupported),
    }
}

fn folder_to_path(folder: PickedFolder) -> Result<PathBuf, PickerError> {
    match folder {
        PickedFolder::Path(path) => Ok(path),
        PickedFolder::Handle(_) => Err(PickerError::Unsupported),
    }
}

fn to_waft_file_type(ft: FileType) -> WaftFileType {
    WaftFileType {
        label: ft.label,
        extensions: ft.extensions,
        mime_types: ft.mime_types,
    }
}

fn to_waft_open_options(opts: OpenOptions) -> WaftOpenOptions {
    WaftOpenOptions {
        types: opts.types.into_iter().map(to_waft_file_type).collect(),
        initial_folder: None,
        confirm_label: opts.confirm_label,
        writable: opts.writable,
    }
}

fn to_waft_folder_options(opts: FolderOptions) -> WaftFolderOptions {
    WaftFolderOptions {
        initial_folder: None,
        confirm_label: opts.confirm_label,
        writable: opts.writable,
    }
}

fn to_waft_save_options(opts: SaveOptions) -> WaftSaveOptions {
    WaftSaveOptions {
        types: opts.types.into_iter().map(to_waft_file_type).collect(),
        initial_folder: None,
        suggested_name: opts.suggested_name,
        confirm_label: opts.confirm_label,
    }
}

fn from_waft_error(err: WaftDialogError) -> PickerError {
    match err {
        WaftDialogError::Failed(msg) => PickerError::Failed(msg),
    }
}
