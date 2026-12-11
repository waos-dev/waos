//! WIT bridge for `wasdk:file-picker/picker@0.1.0`, gated by `/svc/file-picker`.

use std::sync::Arc;

use waos_bridge_waos_views::ViewObject;
use waos_cap_file_picker::{
    CAP_FILE_PICKER, FilePickerHandle, FileType, FolderOptions, OpenOptions, PickerError,
    SaveOptions,
};
use waos_cap_files::{ExternalTarget, MountTable, MountedEntry, SERVICE_MOUNTS};
use waos_cap_views::{ViewHandle, ViewId};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker, Resource, ResourceTable};

/// Binds a `FilePickerHandle` capability at `/svc/file-picker`.
pub fn with_file_picker(env: ProcessEnv, picker: Arc<FilePickerHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_FILE_PICKER), picker)
}

#[derive(Default)]
struct PickerTable(ResourceTable);

struct PickerHost;

impl HasData for PickerHost {
    type Data<'a> = PickerView<'a>;
}

struct PickerView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:file-picker-host;
            world host {
                import wasdk:file-picker/picker@0.1.0;
            }
        ",
        path: [
            "../waos-views/wit/wasdk-views",
            "wit/wasdk-file-picker",
        ],
        imports: {
            default: trappable,
        },
        with: {
            "wasdk:views/views.view": waos_bridge_waos_views::ViewObject,
            "wasdk:file-picker/picker.picked-entry": waos_cap_files::MountedEntry,
            "wasdk:file-picker/picker.open-options": waos_cap_file_picker::OpenOptions,
            "wasdk:file-picker/picker.folder-options": waos_cap_file_picker::FolderOptions,
            "wasdk:file-picker/picker.save-options": waos_cap_file_picker::SaveOptions,
        },
    });
}

use bindings::wasdk::file_picker::picker as wit;

pub struct FilePickerBridge;

impl Interface for FilePickerBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        wit::add_to_linker::<_, PickerHost>(linker, |wp| PickerView(wp))
    }
}

fn get_picker(proc: &ProcessHandle) -> Option<Arc<FilePickerHandle>> {
    proc.namespace()
        .get::<FilePickerHandle>(&Namespace::service_path(CAP_FILE_PICKER))
}

fn mount_target(
    proc: &ProcessHandle,
    target: ExternalTarget,
) -> Result<MountedEntry, wit::PickerError> {
    let Some(mounts) = proc
        .namespace()
        .get::<MountTable>(&Namespace::service_path(SERVICE_MOUNTS))
    else {
        return Err(wit::PickerError::Denied);
    };
    mounts
        .mount(proc.namespace(), target)
        .map_err(wit::PickerError::Failed)
}

fn finish_optional(
    accessor: &Accessor<WasmProcess, PickerHost>,
    proc: &ProcessHandle,
    result: Result<Option<ExternalTarget>, PickerError>,
) -> wasmtime::Result<Result<Option<Resource<MountedEntry>>, wit::PickerError>> {
    match result {
        Ok(Some(target)) => match mount_target(proc, target) {
            Ok(entry) => {
                let res = accessor
                    .with(|mut access| access.get().0.state_mut::<PickerTable>().0.push(entry))?;
                Ok(Ok(Some(res)))
            }
            Err(err) => Ok(Err(err)),
        },
        Ok(None) => Ok(Ok(None)),
        Err(err) => Ok(Err(to_wit_error(err))),
    }
}

fn resolve_parent(
    proc: &ProcessHandle,
    parent: Option<Resource<ViewObject>>,
) -> wasmtime::Result<Option<ViewId>> {
    let Some(res) = parent else {
        return Ok(None);
    };
    let view: Arc<ViewHandle> = proc.handles().get(HandleId::from_raw(res.rep()))?;
    Ok(Some(view.id()))
}

fn from_wit_file_type(ft: wit::FileType) -> FileType {
    FileType {
        label: ft.label,
        extensions: ft.extensions,
        mime_types: ft.mime_types,
    }
}

fn to_wit_error(err: PickerError) -> wit::PickerError {
    match err {
        PickerError::Denied => wit::PickerError::Denied,
        PickerError::Unsupported => wit::PickerError::Unsupported,
        PickerError::Failed(msg) => wit::PickerError::Failed(msg),
    }
}

impl wit::Host for PickerView<'_> {}

impl wit::HostWithStore<WasmProcess> for PickerHost {
    async fn open_file(
        accessor: &Accessor<WasmProcess, Self>,
        parent: Option<Resource<ViewObject>>,
        options: Resource<OpenOptions>,
    ) -> wasmtime::Result<Result<Option<Resource<MountedEntry>>, wit::PickerError>> {
        let (proc, picker, parent_id, opts) =
            accessor.with(|mut access| -> wasmtime::Result<_> {
                let (proc, table) = access.get().0.split_mut::<PickerTable>();
                let parent_id = resolve_parent(proc, parent)?;
                let opts = table.0.get(&options)?.clone();
                Ok((proc.clone(), get_picker(proc), parent_id, opts))
            })?;
        let Some(picker) = picker else {
            return Ok(Err(wit::PickerError::Denied));
        };
        let res = picker.open_file(parent_id, opts).await;
        finish_optional(accessor, &proc, res)
    }

    async fn open_files(
        accessor: &Accessor<WasmProcess, Self>,
        parent: Option<Resource<ViewObject>>,
        options: Resource<OpenOptions>,
    ) -> wasmtime::Result<Result<Vec<Resource<MountedEntry>>, wit::PickerError>> {
        let (proc, picker, parent_id, opts) =
            accessor.with(|mut access| -> wasmtime::Result<_> {
                let (proc, table) = access.get().0.split_mut::<PickerTable>();
                let parent_id = resolve_parent(proc, parent)?;
                let opts = table.0.get(&options)?.clone();
                Ok((proc.clone(), get_picker(proc), parent_id, opts))
            })?;
        let Some(picker) = picker else {
            return Ok(Err(wit::PickerError::Denied));
        };
        match picker.open_files(parent_id, opts).await {
            Ok(targets) => {
                let mut mounted = Vec::with_capacity(targets.len());
                for target in targets {
                    match mount_target(&proc, target) {
                        Ok(entry) => mounted.push(entry),
                        Err(err) => return Ok(Err(err)),
                    }
                }
                let out = accessor.with(|mut access| -> wasmtime::Result<_> {
                    let table = &mut access.get().0.state_mut::<PickerTable>().0;
                    let mut out = Vec::with_capacity(mounted.len());
                    for entry in mounted {
                        out.push(table.push(entry)?);
                    }
                    Ok(out)
                })?;
                Ok(Ok(out))
            }
            Err(err) => Ok(Err(to_wit_error(err))),
        }
    }

    async fn open_folder(
        accessor: &Accessor<WasmProcess, Self>,
        parent: Option<Resource<ViewObject>>,
        options: Resource<FolderOptions>,
    ) -> wasmtime::Result<Result<Option<Resource<MountedEntry>>, wit::PickerError>> {
        let (proc, picker, parent_id, opts) =
            accessor.with(|mut access| -> wasmtime::Result<_> {
                let (proc, table) = access.get().0.split_mut::<PickerTable>();
                let parent_id = resolve_parent(proc, parent)?;
                let opts = table.0.get(&options)?.clone();
                Ok((proc.clone(), get_picker(proc), parent_id, opts))
            })?;
        let Some(picker) = picker else {
            return Ok(Err(wit::PickerError::Denied));
        };
        let res = picker.open_folder(parent_id, opts).await;
        finish_optional(accessor, &proc, res)
    }

    async fn save_file(
        accessor: &Accessor<WasmProcess, Self>,
        parent: Option<Resource<ViewObject>>,
        options: Resource<SaveOptions>,
    ) -> wasmtime::Result<Result<Option<Resource<MountedEntry>>, wit::PickerError>> {
        let (proc, picker, parent_id, opts) =
            accessor.with(|mut access| -> wasmtime::Result<_> {
                let (proc, table) = access.get().0.split_mut::<PickerTable>();
                let parent_id = resolve_parent(proc, parent)?;
                let opts = table.0.get(&options)?.clone();
                Ok((proc.clone(), get_picker(proc), parent_id, opts))
            })?;
        let Some(picker) = picker else {
            return Ok(Err(wit::PickerError::Denied));
        };
        let res = picker.save_file(parent_id, opts).await;
        finish_optional(accessor, &proc, res)
    }
}

impl wit::HostPickedEntry for PickerView<'_> {
    fn path(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<String> {
        Ok(self
            .0
            .state_mut::<PickerTable>()
            .0
            .get(&entry)?
            .path
            .clone())
    }

    fn display_name(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<String> {
        Ok(self
            .0
            .state_mut::<PickerTable>()
            .0
            .get(&entry)?
            .display_name
            .clone())
    }

    fn is_directory(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<bool> {
        Ok(self
            .0
            .state_mut::<PickerTable>()
            .0
            .get(&entry)?
            .is_directory)
    }

    fn drop(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<()> {
        self.0.state_mut::<PickerTable>().0.delete(entry)?;
        Ok(())
    }
}

impl wit::HostOpenOptions for PickerView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<OpenOptions>> {
        Ok(self
            .0
            .state_mut::<PickerTable>()
            .0
            .push(OpenOptions::default())?)
    }

    fn add_type(
        &mut self,
        opts: Resource<OpenOptions>,
        file_type: wit::FileType,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .types
            .push(from_wit_file_type(file_type));
        Ok(())
    }

    fn set_initial_folder(
        &mut self,
        opts: Resource<OpenOptions>,
        path: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .initial_folder = Some(path);
        Ok(())
    }

    fn set_confirm_label(
        &mut self,
        opts: Resource<OpenOptions>,
        label: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .confirm_label = Some(label);
        Ok(())
    }

    fn set_writable(
        &mut self,
        opts: Resource<OpenOptions>,
        writable: bool,
    ) -> wasmtime::Result<()> {
        self.0.state_mut::<PickerTable>().0.get_mut(&opts)?.writable = writable;
        Ok(())
    }

    fn drop(&mut self, opts: Resource<OpenOptions>) -> wasmtime::Result<()> {
        self.0.state_mut::<PickerTable>().0.delete(opts)?;
        Ok(())
    }
}

impl wit::HostFolderOptions for PickerView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<FolderOptions>> {
        Ok(self
            .0
            .state_mut::<PickerTable>()
            .0
            .push(FolderOptions::default())?)
    }

    fn set_initial_folder(
        &mut self,
        opts: Resource<FolderOptions>,
        path: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .initial_folder = Some(path);
        Ok(())
    }

    fn set_confirm_label(
        &mut self,
        opts: Resource<FolderOptions>,
        label: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .confirm_label = Some(label);
        Ok(())
    }

    fn set_writable(
        &mut self,
        opts: Resource<FolderOptions>,
        writable: bool,
    ) -> wasmtime::Result<()> {
        self.0.state_mut::<PickerTable>().0.get_mut(&opts)?.writable = writable;
        Ok(())
    }

    fn drop(&mut self, opts: Resource<FolderOptions>) -> wasmtime::Result<()> {
        self.0.state_mut::<PickerTable>().0.delete(opts)?;
        Ok(())
    }
}

impl wit::HostSaveOptions for PickerView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<SaveOptions>> {
        Ok(self
            .0
            .state_mut::<PickerTable>()
            .0
            .push(SaveOptions::default())?)
    }

    fn add_type(
        &mut self,
        opts: Resource<SaveOptions>,
        file_type: wit::FileType,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .types
            .push(from_wit_file_type(file_type));
        Ok(())
    }

    fn set_initial_folder(
        &mut self,
        opts: Resource<SaveOptions>,
        path: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .initial_folder = Some(path);
        Ok(())
    }

    fn set_suggested_name(
        &mut self,
        opts: Resource<SaveOptions>,
        name: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .suggested_name = Some(name);
        Ok(())
    }

    fn set_confirm_label(
        &mut self,
        opts: Resource<SaveOptions>,
        label: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PickerTable>()
            .0
            .get_mut(&opts)?
            .confirm_label = Some(label);
        Ok(())
    }

    fn drop(&mut self, opts: Resource<SaveOptions>) -> wasmtime::Result<()> {
        self.0.state_mut::<PickerTable>().0.delete(opts)?;
        Ok(())
    }
}
