//! WIT bridge for `wasdk:data-transfer/transfer@0.1.0`.
//!
//! Owns the shared `DataTransferTable` resource table so `wasdk:clipboard` and future
//! `wasdk:views` drag-and-drop exchange `data-item` and `data-draft` resources seamlessly.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use waos_cap_data_transfer::{
    DataDraft, DataItemHandle, DataRequestHandle, PromiseReceiver, TransferError,
};
use waos_cap_files::{MountTable, MountedEntry, SERVICE_MOUNTS};
use waos_kernel::{Namespace, RevokeToken};
use waos_runner_wasm::{Interface, WasmProcess, stream_reader};
use wasmtime::StoreContextMut;
use wasmtime::component::{
    Access, Accessor, FutureConsumer, FutureReader, HasData, Linker, Resource, ResourceTable,
    Source, StreamConsumer, StreamReader, StreamResult,
};

/// Per-process `ResourceTable` holding `wasdk:data-transfer/transfer` resources
/// (`data-draft`, `data-item`, `data-request`, `transferred-entry`).
#[derive(Default)]
pub struct DataTransferTable(pub ResourceTable);

impl DataTransferTable {
    pub fn push_item(
        &mut self,
        item: DataItemHandle,
    ) -> wasmtime::Result<Resource<DataItemHandle>> {
        Ok(self.0.push(item)?)
    }

    pub fn take_drafts(
        &mut self,
        items: Vec<Resource<DataDraft>>,
    ) -> wasmtime::Result<Vec<DataDraft>> {
        let mut drafts = Vec::with_capacity(items.len());
        for res in items {
            drafts.push(self.0.delete(res)?);
        }
        Ok(drafts)
    }
}

struct DataTransferHost;

impl HasData for DataTransferHost {
    type Data<'a> = DataTransferView<'a>;
}

struct DataTransferView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:data-transfer-host;
            world host {
                import wasdk:data-transfer/transfer@0.1.0;
            }
        ",
        path: ["wit/wasdk-data-transfer"],
        imports: {
            "wasdk:data-transfer/transfer.[method]data-draft.add-promise": store | trappable,
            "wasdk:data-transfer/transfer.[method]data-draft.add-file-promise": store | trappable,
            "wasdk:data-transfer/transfer.[method]data-request.provide-stream": store | trappable,
            default: trappable,
        },
        with: {
            "wasdk:data-transfer/transfer.transferred-entry": waos_cap_files::MountedEntry,
            "wasdk:data-transfer/transfer.data-request": waos_cap_data_transfer::DataRequestHandle,
            "wasdk:data-transfer/transfer.data-draft": waos_cap_data_transfer::DataDraft,
            "wasdk:data-transfer/transfer.data-item": waos_cap_data_transfer::DataItemHandle,
        },
    });
}

/// Re-exported generated `wasdk:data-transfer/transfer` module for dependent bridges (`with:`).
pub use bindings::wasdk::data_transfer::transfer as wit;

pub struct DataTransferBridge;

impl Interface for DataTransferBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        wit::add_to_linker::<_, DataTransferHost>(linker, |wp| DataTransferView(wp))
    }
}

/// Converts capability `TransferError` to the generated WIT `transfer-error` variant.
pub fn to_wit_error(err: TransferError) -> wit::TransferError {
    match err {
        TransferError::Changed => wit::TransferError::Changed,
        TransferError::NotFound => wit::TransferError::NotFound,
        TransferError::Denied => wit::TransferError::Denied,
        TransferError::Unsupported => wit::TransferError::Unsupported,
        TransferError::Failed(msg) => wit::TransferError::Failed(msg),
    }
}

fn promise_stream(
    access: Access<WasmProcess, DataTransferHost>,
    rx: PromiseReceiver,
) -> wasmtime::Result<StreamReader<Resource<DataRequestHandle>>> {
    let revoke = RevokeToken::never();
    let stream = revoke.channel(rx);
    stream_reader(access, Some(stream), move |mut store, req| {
        let handle = DataRequestHandle::new(req, revoke.clone());
        Ok(store
            .data_mut()
            .state_mut::<DataTransferTable>()
            .0
            .push(handle)?)
    })
}

impl wit::Host for DataTransferView<'_> {}

impl wit::HostTransferredEntry for DataTransferView<'_> {
    fn path(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<String> {
        Ok(self
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get(&entry)?
            .path
            .clone())
    }

    fn display_name(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<String> {
        Ok(self
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get(&entry)?
            .display_name
            .clone())
    }

    fn is_directory(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<bool> {
        Ok(self
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get(&entry)?
            .is_directory)
    }

    fn drop(&mut self, entry: Resource<MountedEntry>) -> wasmtime::Result<()> {
        self.0.state_mut::<DataTransferTable>().0.delete(entry)?;
        Ok(())
    }
}

impl wit::HostDataDraft for DataTransferView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<DataDraft>> {
        Ok(self
            .0
            .state_mut::<DataTransferTable>()
            .0
            .push(DataDraft::new())?)
    }

    fn add_data(
        &mut self,
        draft: Resource<DataDraft>,
        mime: String,
        data: Vec<u8>,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<DataTransferTable>()
            .0
            .get_mut(&draft)?
            .add_data(mime, data);
        Ok(())
    }

    fn add_file(&mut self, draft: Resource<DataDraft>, path: String) -> wasmtime::Result<()> {
        self.0
            .state_mut::<DataTransferTable>()
            .0
            .get_mut(&draft)?
            .add_file(path);
        Ok(())
    }

    fn drop(&mut self, draft: Resource<DataDraft>) -> wasmtime::Result<()> {
        self.0.state_mut::<DataTransferTable>().0.delete(draft)?;
        Ok(())
    }
}

impl wit::HostDataDraftWithStore<WasmProcess> for DataTransferHost {
    fn add_promise(
        mut access: Access<WasmProcess, Self>,
        draft: Resource<DataDraft>,
        mime: String,
    ) -> wasmtime::Result<StreamReader<Resource<DataRequestHandle>>> {
        let rx = access
            .get()
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get_mut(&draft)?
            .add_promise(mime);
        promise_stream(access, rx)
    }

    fn add_file_promise(
        mut access: Access<WasmProcess, Self>,
        draft: Resource<DataDraft>,
        name: String,
    ) -> wasmtime::Result<StreamReader<Resource<DataRequestHandle>>> {
        let rx = access
            .get()
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get_mut(&draft)?
            .add_file_promise(name);
        promise_stream(access, rx)
    }
}

impl wit::HostDataItem for DataTransferView<'_> {
    fn types(&mut self, item: Resource<DataItemHandle>) -> wasmtime::Result<Vec<String>> {
        Ok(self
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get(&item)?
            .types())
    }

    fn has_file(&mut self, item: Resource<DataItemHandle>) -> wasmtime::Result<bool> {
        Ok(self
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get(&item)?
            .has_file())
    }

    fn drop(&mut self, item: Resource<DataItemHandle>) -> wasmtime::Result<()> {
        self.0.state_mut::<DataTransferTable>().0.delete(item)?;
        Ok(())
    }
}

impl wit::HostDataItemWithStore<WasmProcess> for DataTransferHost {
    async fn read(
        accessor: &Accessor<WasmProcess, Self>,
        item: Resource<DataItemHandle>,
        mime: String,
    ) -> wasmtime::Result<Result<StreamReader<u8>, wit::TransferError>> {
        let item = accessor.with(|mut access| -> wasmtime::Result<_> {
            Ok(access
                .get()
                .0
                .state_mut::<DataTransferTable>()
                .0
                .get(&item)?
                .clone())
        })?;
        match item.read(&mime).await {
            Ok(bytes) => {
                let reader = accessor.with(|access| StreamReader::new(access, bytes))?;
                Ok(Ok(reader))
            }
            Err(err) => Ok(Err(to_wit_error(err))),
        }
    }

    async fn open_file(
        accessor: &Accessor<WasmProcess, Self>,
        item: Resource<DataItemHandle>,
    ) -> wasmtime::Result<Result<Resource<MountedEntry>, wit::TransferError>> {
        let (proc, item) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let (proc, table) = access.get().0.split_mut::<DataTransferTable>();
            Ok((proc.clone(), table.0.get(&item)?.clone()))
        })?;
        match item.open_file().await {
            Ok(target) => {
                let Some(mounts) = proc
                    .namespace()
                    .get::<MountTable>(&Namespace::service_path(SERVICE_MOUNTS))
                else {
                    return Ok(Err(wit::TransferError::Denied));
                };
                match mounts.mount(proc.namespace(), target) {
                    Ok(entry) => {
                        let res = accessor.with(|mut access| {
                            access
                                .get()
                                .0
                                .state_mut::<DataTransferTable>()
                                .0
                                .push(entry)
                        })?;
                        Ok(Ok(res))
                    }
                    Err(msg) => Ok(Err(wit::TransferError::Failed(msg))),
                }
            }
            Err(err) => Ok(Err(to_wit_error(err))),
        }
    }
}

impl wit::HostDataRequest for DataTransferView<'_> {
    fn provide_bytes(
        &mut self,
        req: Resource<DataRequestHandle>,
        data: Vec<u8>,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<DataTransferTable>()
            .0
            .get(&req)?
            .provide_bytes(data);
        Ok(())
    }

    fn fail(&mut self, req: Resource<DataRequestHandle>, reason: String) -> wasmtime::Result<()> {
        self.0
            .state_mut::<DataTransferTable>()
            .0
            .get(&req)?
            .fail(reason);
        Ok(())
    }

    fn drop(&mut self, req: Resource<DataRequestHandle>) -> wasmtime::Result<()> {
        self.0.state_mut::<DataTransferTable>().0.delete(req)?;
        Ok(())
    }
}

impl wit::HostDataRequestWithStore<WasmProcess> for DataTransferHost {
    fn provide_stream(
        mut access: Access<WasmProcess, Self>,
        req: Resource<DataRequestHandle>,
        data: StreamReader<u8>,
        done: FutureReader<Result<(), String>>,
    ) -> wasmtime::Result<()> {
        let handle = access
            .get()
            .0
            .state_mut::<DataTransferTable>()
            .0
            .get(&req)?
            .clone();
        let state = Arc::new(Mutex::new(StreamProvideState::new(handle)));
        data.pipe(&mut access, RequestChunkConsumer(state.clone()))?;
        done.pipe(&mut access, RequestDoneConsumer(state))
    }
}

struct StreamProvideState {
    handle: DataRequestHandle,
    stream_ended: bool,
    done_result: Option<Result<(), String>>,
    finished: bool,
}

impl StreamProvideState {
    fn new(handle: DataRequestHandle) -> Self {
        Self {
            handle,
            stream_ended: false,
            done_result: None,
            finished: false,
        }
    }

    fn maybe_finish(&mut self) {
        if self.finished {
            return;
        }
        if let Some(Err(msg)) = &self.done_result {
            self.finished = true;
            self.handle.finish_stream(Err(msg.clone()));
            return;
        }
        if self.stream_ended
            && let Some(res) = self.done_result.take()
        {
            self.finished = true;
            self.handle.finish_stream(res);
        }
    }
}

struct RequestChunkConsumer(Arc<Mutex<StreamProvideState>>);

impl StreamConsumer<WasmProcess> for RequestChunkConsumer {
    type Item = u8;

    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<WasmProcess>,
        source: Source<Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut source = source.as_direct(store);
        let bytes = source.remaining()?;
        if bytes.is_empty() {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let chunk = bytes.to_vec();
        let len = chunk.len();
        source.mark_read(len);
        let st = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if !st.handle.push_chunk(chunk) {
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

impl Drop for RequestChunkConsumer {
    fn drop(&mut self) {
        let mut st = self.0.lock().unwrap_or_else(|p| p.into_inner());
        st.stream_ended = true;
        st.maybe_finish();
    }
}

struct RequestDoneConsumer(Arc<Mutex<StreamProvideState>>);

impl FutureConsumer<WasmProcess> for RequestDoneConsumer {
    type Item = Result<(), String>;

    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        store: StoreContextMut<WasmProcess>,
        mut source: Source<Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<()>> {
        let mut outcome = None;
        source.read(store, &mut outcome)?;
        let mut st = self.0.lock().unwrap_or_else(|p| p.into_inner());
        st.done_result =
            Some(outcome.unwrap_or_else(|| Err("done future dropped without result".to_owned())));
        st.maybe_finish();
        Poll::Ready(Ok(()))
    }
}

impl Drop for RequestDoneConsumer {
    fn drop(&mut self) {
        let mut st = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if st.done_result.is_none() && !st.finished {
            st.done_result = Some(Err("done future closed without result".to_owned()));
            st.maybe_finish();
        }
    }
}
