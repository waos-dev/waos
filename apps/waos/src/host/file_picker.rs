//! `WaftFilePicker` (`waos_cap_file_picker::FilePicker`) dispatching native `waft-embedder`
//! `FileDialogs` directly onto `waft::App` via [`MainThread`].

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft_embedder::{
    Bookmark, FileDialogError as WaftDialogError, FileType as WaftFileType,
    FolderOptions as WaftFolderOptions, OpenOptions as WaftOpenOptions, PickedFile, PickedFolder,
    PickedItem, PickedRef, Reopened, SaveOptions as WaftSaveOptions, ViewId as WaftViewId,
};
use waos_boot::MountReopener;
use waos_cap_file_picker::{
    ExternalTarget, FilePicker, FileType, FolderOptions, OpenOptions, PickerError, SaveOptions,
};
use waos_cap_files::{PersistRef, StoredMount};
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
                    Ok(Some(file)) => {
                        let persist = bookmark_file(cx, &file);
                        picked_file_to_target(cx, file, writable)
                            .await
                            .map(|target| Some(target.with_persist(persist)))
                            .map_err(PickerError::Failed)
                    }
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
                            let persist = bookmark_file(cx, &file);
                            match picked_file_to_target(cx, file, writable).await {
                                Ok(target) => targets.push(target.with_persist(persist)),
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
                    Ok(Some(folder)) => {
                        let persist = bookmark_folder(cx, &folder);
                        picked_folder_to_target(cx, folder, writable)
                            .map(|target| Some(target.with_persist(persist)))
                            .map_err(PickerError::Failed)
                    }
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
                    Ok(Some(file)) => {
                        let persist = bookmark_file(cx, &file);
                        picked_file_to_target(cx, file, true)
                            .await
                            .map(|target| Some(target.with_persist(persist)))
                            .map_err(PickerError::Failed)
                    }
                    Ok(None) => Ok(None),
                    Err(err) => Err(from_waft_error(err)),
                };
                let _ = reply.send(res);
            });
        })
        .await
    }
}

#[async_trait]
impl MountReopener for WaftFilePicker {
    async fn reopen(&self, stored: &StoredMount) -> Result<ExternalTarget, String> {
        let writable = stored.rights.write;
        let identity = stored.persist.identity.clone();
        let token = stored.persist.token.clone();
        let (reply, rx) = oneshot::channel();
        let dispatched = self.main.dispatch(move |app| {
            let platform = app.platform();
            let Some(dialogs) = platform.file_dialogs() else {
                let _ = reply.send(Err("host platform has no file dialogs".to_owned()));
                return;
            };
            let fut = dialogs.reopen(&Bookmark::from_bytes(token.clone()), writable);
            app.spawn(async move |cx| {
                let res = match fut.await {
                    Ok(Reopened { item, refreshed }) => {
                        let next_token = refreshed.map(Bookmark::into_bytes).unwrap_or(token);
                        let persist = PersistRef::new(identity, next_token);
                        picked_item_to_target(cx, item, writable)
                            .await
                            .map(|target| target.with_persist(Some(persist)))
                    }
                    Err(err) => reopen_legacy_desktop_path(cx, &identity, &token, writable)
                        .unwrap_or_else(|| Err(err.to_string())),
                };
                let _ = reply.send(res);
            });
        });
        if !dispatched {
            return Err("desktop host closed".to_owned());
        }
        rx.await
            .unwrap_or_else(|_| Err("desktop host closed".to_owned()))
    }

    fn revoke(&self, stored: &StoredMount) {
        let token = stored.persist.token.clone();
        self.main.dispatch(move |app| {
            let platform = app.platform();
            if let Some(dialogs) = platform.file_dialogs() {
                dialogs.revoke_bookmark(&Bookmark::from_bytes(token));
            }
        });
    }
}

fn bookmark_file(cx: &waft::AsyncApp, file: &PickedFile) -> Option<PersistRef> {
    let identity = file.url();
    let bookmark = cx.update(|app| {
        let platform = app.platform();
        platform
            .file_dialogs()
            .and_then(|dialogs| dialogs.bookmark(PickedRef::File(file)))
    })?;
    Some(PersistRef::new(identity, bookmark.into_bytes()))
}

fn bookmark_folder(cx: &waft::AsyncApp, folder: &PickedFolder) -> Option<PersistRef> {
    let identity = folder.url()?;
    let bookmark = cx.update(|app| {
        let platform = app.platform();
        platform
            .file_dialogs()
            .and_then(|dialogs| dialogs.bookmark(PickedRef::Folder(folder)))
    })?;
    Some(PersistRef::new(identity, bookmark.into_bytes()))
}

async fn picked_item_to_target(
    cx: &waft::AsyncApp,
    item: PickedItem,
    writable: bool,
) -> Result<ExternalTarget, String> {
    match item {
        PickedItem::File(file) => picked_file_to_target(cx, file, writable).await,
        PickedItem::Folder(folder) => picked_folder_to_target(cx, folder, writable),
    }
}

/// Seamless upgrade for pre-Bookmark v0.1.x desktop `mounts.json` records whose token was raw
/// UTF-8 path bytes (`identity = "host:<path>"`), migrating them to Waft bookmarks on reopen.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn reopen_legacy_desktop_path(
    cx: &waft::AsyncApp,
    identity: &str,
    token: &[u8],
    writable: bool,
) -> Option<Result<ExternalTarget, String>> {
    if !identity.starts_with("host:") {
        return None;
    }
    let path_str = std::str::from_utf8(token).ok()?;
    let path = std::path::PathBuf::from(path_str);
    let metadata = std::fs::metadata(&path).ok()?;
    let target = if metadata.is_dir() {
        let pick = PickedFolder::Path(path.clone());
        let migrated = cx.update(|app| {
            let platform = app.platform();
            platform
                .file_dialogs()
                .and_then(|d| d.bookmark(PickedRef::Folder(&pick)))
        });
        ExternalTarget::host_dir(&path, writable)
            .map(|t| {
                t.with_persist(Some(PersistRef::new(
                    identity,
                    migrated
                        .map(Bookmark::into_bytes)
                        .unwrap_or_else(|| token.to_vec()),
                )))
            })
            .map_err(|e| format!("failed to reopen legacy folder {}: {e}", path.display()))
    } else if metadata.is_file() {
        let pick = PickedFile::Path(path.clone());
        let migrated = cx.update(|app| {
            let platform = app.platform();
            platform
                .file_dialogs()
                .and_then(|d| d.bookmark(PickedRef::File(&pick)))
        });
        ExternalTarget::host_file(&path, writable)
            .map(|t| {
                t.with_persist(Some(PersistRef::new(
                    identity,
                    migrated
                        .map(Bookmark::into_bytes)
                        .unwrap_or_else(|| token.to_vec()),
                )))
            })
            .map_err(|e| format!("failed to reopen legacy file {}: {e}", path.display()))
    } else {
        return None;
    };
    Some(target)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn reopen_legacy_desktop_path(
    _cx: &waft::AsyncApp,
    _identity: &str,
    _token: &[u8],
    _writable: bool,
) -> Option<Result<ExternalTarget, String>> {
    None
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
