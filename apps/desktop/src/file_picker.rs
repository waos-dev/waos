//! `WaftFilePicker` (`waos_cap_file_picker::FilePicker`) bridging async guest calls onto
//! `waft-embedder`'s main-thread `FileDialogs` and dynamically mounting approved targets into the
//! calling process's `Namespace`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft_embedder::{
    FileDialogError as WaftDialogError, FileType as WaftFileType,
    FolderOptions as WaftFolderOptions, OpenOptions as WaftOpenOptions, PickedFile, PickedFolder,
    PlatformRef, SaveOptions as WaftSaveOptions, ViewId as WaftViewId,
};
use waos_cap_file_picker::{
    FilePicker, FileType, FolderOptions, OpenOptions, PickedEntry, PickerError, SaveOptions,
};
use waos_cap_files::{DirHandle, DirRights, FsHandle, HostDirectory, SingleFileDir};
use waos_cap_views::ViewId;
use waos_kernel::{Namespace, RevokeToken};

use crate::commands::{MainBridge, MainCmd, MainTasks};

/// Host `FilePicker` capability driven by `DesktopClient`.
pub struct WaftFilePicker {
    bridge: MainBridge,
    next_mount_id: AtomicU64,
}

impl WaftFilePicker {
    pub(crate) fn new(bridge: MainBridge) -> Self {
        Self {
            bridge,
            next_mount_id: AtomicU64::new(1),
        }
    }

    fn mount_file(
        &self,
        ns: &Namespace,
        host_path: PathBuf,
        writable: bool,
    ) -> Result<PickedEntry, PickerError> {
        let dir = SingleFileDir::open_host_file(&host_path, None)
            .map_err(|e| PickerError::Failed(format!("failed to mount file: {e}")))?;
        let display_name = dir.file_name().to_owned();
        let id = self.next_mount_id.fetch_add(1, Ordering::Relaxed);
        let mount_dir = format!("/mounts/{id}");
        let rights = if writable {
            DirRights::READ_WRITE
        } else {
            DirRights::READ_ONLY
        };
        let handle = DirHandle::new(Arc::new(dir), rights, RevokeToken::never());
        ns.bind(&mount_dir, Arc::new(FsHandle::Dir(handle)))
            .map_err(|e| PickerError::Failed(format!("failed to bind file mount: {e}")))?;
        Ok(PickedEntry {
            path: format!("{mount_dir}/{display_name}"),
            display_name,
            is_directory: false,
        })
    }

    fn mount_folder(
        &self,
        ns: &Namespace,
        host_path: PathBuf,
        writable: bool,
    ) -> Result<PickedEntry, PickerError> {
        let dir = HostDirectory::open(&host_path)
            .map_err(|e| PickerError::Failed(format!("failed to mount folder: {e}")))?;
        let display_name = host_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("folder")
            .to_owned();
        let id = self.next_mount_id.fetch_add(1, Ordering::Relaxed);
        let mount_path = format!("/mounts/{id}/{display_name}");
        let rights = if writable {
            DirRights::READ_WRITE
        } else {
            DirRights::READ_ONLY
        };
        let handle = DirHandle::new(Arc::new(dir), rights, RevokeToken::never());
        ns.bind(&mount_path, Arc::new(FsHandle::Dir(handle)))
            .map_err(|e| PickerError::Failed(format!("failed to bind folder mount: {e}")))?;
        Ok(PickedEntry {
            path: mount_path,
            display_name,
            is_directory: true,
        })
    }
}

#[async_trait]
impl FilePicker for WaftFilePicker {
    async fn open_file(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Option<PickedEntry>, PickerError> {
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
            .map(|path| self.mount_file(ns, path, writable))
            .transpose()
    }

    async fn open_files(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<PickedEntry>, PickerError> {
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
            .map(|path| self.mount_file(ns, path, writable))
            .collect()
    }

    async fn open_folder(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<PickedEntry>, PickerError> {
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
            .map(|path| self.mount_folder(ns, path, writable))
            .transpose()
    }

    async fn save_file(
        &self,
        ns: &Namespace,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> Result<Option<PickedEntry>, PickerError> {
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
            .map(|path| self.mount_file(ns, path, true))
            .transpose()
    }
}

/// Main-thread driver forwarding file-picker commands to `waft-embedder::FileDialogs`.
pub(crate) struct MainFilePicker;

impl MainFilePicker {
    pub(crate) fn open_file(
        platform: &PlatformRef,
        parent: Option<WaftViewId>,
        options: OpenOptions,
        tasks: &mut MainTasks,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    ) {
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.open_file(parent, to_waft_open_options(options));
        tasks.spawn(async move {
            let res = match fut.await {
                Ok(Some(file)) => file_to_path(file).map(Some),
                Ok(None) => Ok(None),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }

    pub(crate) fn open_files(
        platform: &PlatformRef,
        parent: Option<WaftViewId>,
        options: OpenOptions,
        tasks: &mut MainTasks,
        reply: oneshot::Sender<Result<Vec<PathBuf>, PickerError>>,
    ) {
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.open_files(parent, to_waft_open_options(options));
        tasks.spawn(async move {
            let res = match fut.await {
                Ok(files) => files.into_iter().map(file_to_path).collect(),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }

    pub(crate) fn open_folder(
        platform: &PlatformRef,
        parent: Option<WaftViewId>,
        options: FolderOptions,
        tasks: &mut MainTasks,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    ) {
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.open_folder(parent, to_waft_folder_options(options));
        tasks.spawn(async move {
            let res = match fut.await {
                Ok(Some(folder)) => folder_to_path(folder).map(Some),
                Ok(None) => Ok(None),
                Err(err) => Err(from_waft_error(err)),
            };
            let _ = reply.send(res);
        });
    }

    pub(crate) fn save_file(
        platform: &PlatformRef,
        parent: Option<WaftViewId>,
        options: SaveOptions,
        tasks: &mut MainTasks,
        reply: oneshot::Sender<Result<Option<PathBuf>, PickerError>>,
    ) {
        let Some(dialogs) = platform.file_dialogs() else {
            let _ = reply.send(Err(PickerError::Unsupported));
            return;
        };
        let fut = dialogs.save_file(parent, to_waft_save_options(options));
        tasks.spawn(async move {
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
