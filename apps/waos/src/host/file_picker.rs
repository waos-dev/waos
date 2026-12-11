//! `WaftFilePicker` (`waos_cap_file_picker::FilePicker`) dispatching native `waft-embedder`
//! `FileDialogs` directly onto `waft::App` via [`MainThread`].

use std::path::PathBuf;

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft_embedder::{
    FileDialogError as WaftDialogError, FileType as WaftFileType,
    FolderOptions as WaftFolderOptions, OpenOptions as WaftOpenOptions, PickedFile, PickedFolder,
    SaveOptions as WaftSaveOptions, ViewId as WaftViewId,
};
use waos_cap_file_picker::{
    ExternalTarget, FilePicker, FileType, FolderOptions, OpenOptions, PickerError, SaveOptions,
};
use waos_cap_views::ViewId;

use super::main_thread::MainThread;

/// Host `FilePicker` capability backed by Waft's `FileDialogs`.
pub struct WaftFilePicker {
    main: MainThread,
}

impl WaftFilePicker {
    pub fn new(main: MainThread) -> Self {
        Self { main }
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
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_open_options(options);
        let picked = run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.open_file(parent, waft_opts);
            app.spawn(async move |_cx| {
                let res = match fut.await {
                    Ok(Some(file)) => file_to_path(file).map(Some),
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await?;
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
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_open_options(options);
        let picked: Vec<PathBuf> = run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.open_files(parent, waft_opts);
            app.spawn(async move |_cx| {
                let res = match fut.await {
                    Ok(files) => files.into_iter().map(file_to_path).collect(),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await?;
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
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_folder_options(options);
        let picked = run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.open_folder(parent, waft_opts);
            app.spawn(async move |_cx| {
                let res = match fut.await {
                    Ok(Some(folder)) => folder_to_path(folder).map(Some),
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await?;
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
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_save_options(options);
        let picked = run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.save_file(parent, waft_opts);
            app.spawn(async move |_cx| {
                let res = match fut.await {
                    Ok(Some(file)) => file_to_path(file).map(Some),
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await?;
        picked
            .map(|path| {
                ExternalTarget::host_file(path, true)
                    .map_err(|e| PickerError::Failed(format!("failed to open save target: {e}")))
            })
            .transpose()
    }
}

async fn run_dialog<T: Send + 'static>(
    main: &MainThread,
    launch: impl FnOnce(&mut waft::App, oneshot::Sender<Result<T, PickerError>>) + Send + 'static,
) -> Result<T, PickerError> {
    let (reply, rx) = oneshot::channel();
    if !main.dispatch(move |app| launch(app, reply)) {
        return Err(PickerError::Failed("desktop host closed".to_owned()));
    }
    rx.await
        .unwrap_or_else(|_| Err(PickerError::Failed("desktop host closed".to_owned())))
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
