//! `waft_embedder::FileDialogs` backed by `wasdk::file_picker`.

use std::path::PathBuf;
use std::rc::Rc;

use waft_embedder::{
    FileDialogError, FileDialogFuture, FileDialogs, FolderOptions, OpenOptions, PickedFile,
    PickedFolder, SaveOptions, ViewId,
};
use wasdk::file_picker;

use crate::views::WasdkView;

pub(crate) struct WasdkFileDialogs {
    lookup_view: Rc<dyn Fn(ViewId) -> Option<Rc<WasdkView>>>,
}

impl WasdkFileDialogs {
    pub(crate) fn new(lookup_view: Rc<dyn Fn(ViewId) -> Option<Rc<WasdkView>>>) -> Self {
        Self { lookup_view }
    }

    fn resolve_parent(&self, parent: Option<ViewId>) -> Option<Rc<WasdkView>> {
        parent.and_then(|id| (self.lookup_view)(id))
    }
}

impl FileDialogs for WasdkFileDialogs {
    fn open_file(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Option<PickedFile>> {
        let parent_view = self.resolve_parent(parent);
        Box::pin(async move {
            let opts = to_wit_open_options(options);
            let res = file_picker::open_file(
                parent_view.as_ref().map(|v| v.platform_view().raw()),
                &opts,
            )
            .await
            .map_err(map_error)?;
            Ok(res.map(|entry| PickedFile::Path(PathBuf::from(entry.path()))))
        })
    }

    fn open_files(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Vec<PickedFile>> {
        let parent_view = self.resolve_parent(parent);
        Box::pin(async move {
            let opts = to_wit_open_options(options);
            let res = file_picker::open_files(
                parent_view.as_ref().map(|v| v.platform_view().raw()),
                &opts,
            )
            .await
            .map_err(map_error)?;
            Ok(res
                .into_iter()
                .map(|entry| PickedFile::Path(PathBuf::from(entry.path())))
                .collect())
        })
    }

    fn open_folder(
        &self,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> FileDialogFuture<Option<PickedFolder>> {
        let parent_view = self.resolve_parent(parent);
        Box::pin(async move {
            let opts = file_picker::FolderOptions::new();
            if let Some(folder) = options.initial_folder {
                opts.set_initial_folder(&folder.to_string_lossy());
            }
            if let Some(label) = options.confirm_label {
                opts.set_confirm_label(&label);
            }
            opts.set_writable(options.writable);
            let res = file_picker::open_folder(
                parent_view.as_ref().map(|v| v.platform_view().raw()),
                &opts,
            )
            .await
            .map_err(map_error)?;
            Ok(res.map(|entry| PickedFolder::Path(PathBuf::from(entry.path()))))
        })
    }

    fn save_file(
        &self,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> FileDialogFuture<Option<PickedFile>> {
        let parent_view = self.resolve_parent(parent);
        Box::pin(async move {
            let opts = file_picker::SaveOptions::new();
            for ft in options.types {
                opts.add_type(&file_picker::FileType {
                    label: ft.label,
                    extensions: ft.extensions,
                    mime_types: ft.mime_types,
                });
            }
            if let Some(folder) = options.initial_folder {
                opts.set_initial_folder(&folder.to_string_lossy());
            }
            if let Some(name) = options.suggested_name {
                opts.set_suggested_name(&name);
            }
            if let Some(label) = options.confirm_label {
                opts.set_confirm_label(&label);
            }
            let res = file_picker::save_file(
                parent_view.as_ref().map(|v| v.platform_view().raw()),
                &opts,
            )
            .await
            .map_err(map_error)?;
            Ok(res.map(|entry| PickedFile::Path(PathBuf::from(entry.path()))))
        })
    }
}

fn to_wit_open_options(options: OpenOptions) -> file_picker::OpenOptions {
    let opts = file_picker::OpenOptions::new();
    for ft in options.types {
        opts.add_type(&file_picker::FileType {
            label: ft.label,
            extensions: ft.extensions,
            mime_types: ft.mime_types,
        });
    }
    if let Some(folder) = options.initial_folder {
        opts.set_initial_folder(&folder.to_string_lossy());
    }
    if let Some(label) = options.confirm_label {
        opts.set_confirm_label(&label);
    }
    opts.set_writable(options.writable);
    opts
}

fn map_error(err: file_picker::PickerError) -> FileDialogError {
    match err {
        file_picker::PickerError::Denied => FileDialogError::Failed("permission denied".to_owned()),
        file_picker::PickerError::Unsupported => FileDialogError::Failed("unsupported".to_owned()),
        file_picker::PickerError::Failed(msg) => FileDialogError::Failed(msg),
    }
}
