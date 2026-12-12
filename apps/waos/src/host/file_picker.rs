//! `WaftFilePicker` (`waos_cap_file_picker::FilePicker`) dispatching native `waft-embedder`
//! `FileDialogs` directly onto `waft::App` via [`MainThread`].

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft_embedder::{
    FileDialogError as WaftDialogError, FileType as WaftFileType,
    FolderOptions as WaftFolderOptions, OpenOptions as WaftOpenOptions,
    SaveOptions as WaftSaveOptions, ViewId as WaftViewId,
};
use waos_cap_file_picker::{
    ExternalTarget, FilePicker, FileType, FolderOptions, OpenOptions, PickerError, SaveOptions,
};
use waos_cap_views::ViewId;

use super::main_thread::MainThread;
use super::picked_handles::{picked_file_to_target, picked_folder_to_target};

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
        run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.open_file(parent, waft_opts);
            app.spawn(async move |cx| {
                let res = match fut.await {
                    Ok(Some(file)) => picked_file_to_target(cx, file, writable)
                        .await
                        .map(Some)
                        .map_err(PickerError::Failed),
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await
    }

    async fn open_files(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<ExternalTarget>, PickerError> {
        let writable = options.writable;
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_open_options(options);
        run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.open_files(parent, waft_opts);
            app.spawn(async move |cx| {
                let res = match fut.await {
                    Ok(files) => {
                        let mut targets = Vec::with_capacity(files.len());
                        let mut failed = None;
                        for file in files {
                            match picked_file_to_target(cx, file, writable).await {
                                Ok(target) => targets.push(target),
                                Err(msg) => {
                                    failed = Some(PickerError::Failed(msg));
                                    break;
                                }
                            }
                        }
                        match failed {
                            Some(err) => Err(err),
                            None => Ok(targets),
                        }
                    }
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await
    }

    async fn open_folder(
        &self,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let writable = options.writable;
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_folder_options(options);
        run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.open_folder(parent, waft_opts);
            app.spawn(async move |cx| {
                let res = match fut.await {
                    Ok(Some(folder)) => picked_folder_to_target(cx, folder, writable)
                        .map(Some)
                        .map_err(PickerError::Failed),
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await
    }

    async fn save_file(
        &self,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let parent = parent.map(|id| WaftViewId(id.raw()));
        let waft_opts = to_waft_save_options(options);
        run_dialog(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err(PickerError::Unsupported));
                return;
            };
            let fut = dialogs.save_file(parent, waft_opts);
            app.spawn(async move |cx| {
                let res = match fut.await {
                    Ok(Some(file)) => picked_file_to_target(cx, file, true)
                        .await
                        .map(Some)
                        .map_err(PickerError::Failed),
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await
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
