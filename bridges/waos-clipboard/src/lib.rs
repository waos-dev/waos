//! WIT bridge for `wasdk:clipboard/clipboard@0.1.0`, gated by `/svc/clipboard.read` and
//! `/svc/clipboard.write`.
//!
//! Shares `DataTransferTable` and `wasdk:data-transfer/transfer` types with
//! `waos-bridge-waos-data-transfer`.

use std::sync::Arc;
use std::time::Duration;

use waos_bridge_waos_data_transfer::{DataTransferTable, to_wit_error, wit as wit_tx};
use waos_cap_clipboard::{
    CAP_CLIPBOARD_READ, CAP_CLIPBOARD_WRITE, ClipboardReadHandle, ClipboardWriteHandle,
    CopyOptions, CopyRequestHandle, PasteHandle,
};
use waos_cap_data_transfer::{DataDraft, DataItemHandle};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess, stream_reader};
use wasmtime::component::{
    Access, Accessor, HasData, Linker, Resource, ResourceTable, StreamReader,
};

/// Binds a `ClipboardReadHandle` capability at `/svc/clipboard.read`.
pub fn with_clipboard_read(env: ProcessEnv, read: Arc<ClipboardReadHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_CLIPBOARD_READ), read)
}

/// Binds a `ClipboardWriteHandle` capability at `/svc/clipboard.write`.
pub fn with_clipboard_write(env: ProcessEnv, write: Arc<ClipboardWriteHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_CLIPBOARD_WRITE), write)
}

#[derive(Default)]
struct ClipboardTable(ResourceTable);

struct ClipboardHost;

impl HasData for ClipboardHost {
    type Data<'a> = ClipboardView<'a>;
}

struct ClipboardView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:clipboard-host;
            world host {
                import wasdk:clipboard/clipboard@0.1.0;
            }
        ",
        path: [
            "../waos-data-transfer/wit/wasdk-data-transfer",
            "wit/wasdk-clipboard",
        ],
        imports: {
            "wasdk:clipboard/clipboard.watch-clipboard": store | trappable,
            default: trappable,
        },
        with: {
            "wasdk:data-transfer/transfer": waos_bridge_waos_data_transfer::wit,
            "wasdk:clipboard/clipboard.copy-options": waos_cap_clipboard::CopyOptions,
            "wasdk:clipboard/clipboard.copy-request": waos_cap_clipboard::CopyRequestHandle,
            "wasdk:clipboard/clipboard.paste": waos_cap_clipboard::PasteHandle,
        },
    });
}

use bindings::wasdk::clipboard::clipboard as wit_cb;

pub struct ClipboardBridge;

impl Interface for ClipboardBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        wit_cb::add_to_linker::<_, ClipboardHost>(linker, |wp| ClipboardView(wp))
    }
}

fn get_read(proc: &ProcessHandle) -> Option<Arc<ClipboardReadHandle>> {
    proc.namespace()
        .get::<ClipboardReadHandle>(&Namespace::service_path(CAP_CLIPBOARD_READ))
}

fn get_write(proc: &ProcessHandle) -> Option<Arc<ClipboardWriteHandle>> {
    proc.namespace()
        .get::<ClipboardWriteHandle>(&Namespace::service_path(CAP_CLIPBOARD_WRITE))
}

impl wit_cb::Host for ClipboardView<'_> {}

impl wit_cb::HostWithStore<WasmProcess> for ClipboardHost {
    async fn items(
        accessor: &Accessor<WasmProcess, Self>,
    ) -> wasmtime::Result<Vec<Resource<DataItemHandle>>> {
        let reader = accessor.with(|mut access| get_read(access.get().0.process()));
        let Some(reader) = reader else {
            return Ok(Vec::new());
        };
        let list = reader.items().await.unwrap_or_default();
        accessor.with(|mut access| {
            let table = access.get().0.state_mut::<DataTransferTable>();
            let mut out = Vec::with_capacity(list.len());
            for item in list {
                out.push(table.push_item(item)?);
            }
            Ok(out)
        })
    }

    fn watch_clipboard(
        mut access: Access<WasmProcess, Self>,
    ) -> wasmtime::Result<StreamReader<()>> {
        let stream = get_read(access.get().0.process()).and_then(|r| r.subscribe_changes().ok());
        stream_reader(access, stream, |_, ()| Ok(()))
    }

    async fn write(
        accessor: &Accessor<WasmProcess, Self>,
        items: Vec<Resource<DataDraft>>,
        options: Resource<CopyOptions>,
    ) -> wasmtime::Result<Result<(), wit_tx::TransferError>> {
        let (writer, drafts, opts) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let wp = &mut access.get().0;
            let writer = get_write(wp.process());
            let opts = *wp.state_mut::<ClipboardTable>().0.get(&options)?;
            let drafts = wp.state_mut::<DataTransferTable>().take_drafts(items)?;
            Ok((writer, drafts, opts))
        })?;

        let Some(writer) = writer else {
            return Ok(Err(wit_tx::TransferError::Denied));
        };
        Ok(writer.write(drafts, opts).await.map_err(to_wit_error))
    }

    async fn flush(accessor: &Accessor<WasmProcess, Self>) -> wasmtime::Result<()> {
        let writer = accessor.with(|mut access| get_write(access.get().0.process()));
        if let Some(writer) = writer {
            let _ = writer.flush().await;
        }
        Ok(())
    }
}

impl wit_cb::HostCopyOptions for ClipboardView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<CopyOptions>> {
        Ok(self
            .0
            .state_mut::<ClipboardTable>()
            .0
            .push(CopyOptions::default())?)
    }

    fn set_sensitive(
        &mut self,
        opts: Resource<CopyOptions>,
        sensitive: bool,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<ClipboardTable>()
            .0
            .get_mut(&opts)?
            .sensitive = sensitive;
        Ok(())
    }

    fn set_this_device_only(
        &mut self,
        opts: Resource<CopyOptions>,
        this_device_only: bool,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<ClipboardTable>()
            .0
            .get_mut(&opts)?
            .this_device_only = this_device_only;
        Ok(())
    }

    fn set_expires_after(
        &mut self,
        opts: Resource<CopyOptions>,
        nanos: u64,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<ClipboardTable>()
            .0
            .get_mut(&opts)?
            .expires_after = Some(Duration::from_nanos(nanos));
        Ok(())
    }

    fn drop(&mut self, opts: Resource<CopyOptions>) -> wasmtime::Result<()> {
        self.0.state_mut::<ClipboardTable>().0.delete(opts)?;
        Ok(())
    }
}

impl wit_cb::HostCopyRequest for ClipboardView<'_> {
    fn drop(&mut self, req: Resource<CopyRequestHandle>) -> wasmtime::Result<()> {
        self.0.state_mut::<ClipboardTable>().0.delete(req)?;
        Ok(())
    }
}

impl wit_cb::HostCopyRequestWithStore<WasmProcess> for ClipboardHost {
    async fn write(
        accessor: &Accessor<WasmProcess, Self>,
        req: Resource<CopyRequestHandle>,
        items: Vec<Resource<DataDraft>>,
        options: Resource<CopyOptions>,
    ) -> wasmtime::Result<Result<(), wit_tx::TransferError>> {
        let (copy_req, drafts, opts) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let wp = &mut access.get().0;
            let (copy_req, opts) = {
                let table = &wp.state_mut::<ClipboardTable>().0;
                (table.get(&req)?.clone(), *table.get(&options)?)
            };
            let drafts = wp.state_mut::<DataTransferTable>().take_drafts(items)?;
            Ok((copy_req, drafts, opts))
        })?;

        Ok(copy_req.write(drafts, opts).await.map_err(to_wit_error))
    }
}

impl wit_cb::HostPaste for ClipboardView<'_> {
    fn items(
        &mut self,
        paste: Resource<PasteHandle>,
    ) -> wasmtime::Result<Vec<Resource<DataItemHandle>>> {
        let list = self.0.state_mut::<ClipboardTable>().0.get(&paste)?.items();
        let table = self.0.state_mut::<DataTransferTable>();
        let mut out = Vec::with_capacity(list.len());
        for item in list {
            out.push(table.push_item(item)?);
        }
        Ok(out)
    }

    fn drop(&mut self, paste: Resource<PasteHandle>) -> wasmtime::Result<()> {
        self.0.state_mut::<ClipboardTable>().0.delete(paste)?;
        Ok(())
    }
}
