//! Standalone WIT bridge for `wasdk:file-watching@0.1.0`.
//!
//! Operates directly on `wasi:filesystem/types` `Descriptor`s (`waos_bridge_wasi_fs::DescriptorObject`)
//! so directory watching inherits the exact same `DirHandle` permissions (`DirRights::READ`) and
//! live `RevokeToken` cancellation as filesystem reads.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::Stream;
use waos_bridge_wasi_fs::DescriptorObject;
use waos_cap_files::{DirWatch, FileChange, FileError, FsHandle};
use waos_kernel::{HandleId, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{
    Accessor, Destination, HasData, Linker, Resource, StreamProducer, StreamReader, StreamResult,
};
use wasmtime::{AsContextMut, StoreContextMut};

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:host;
            world host {
                import wasdk:file-watching/file-watching@0.1.0;
            }
        ",
        path: [
            "../wasi-fs/wit/wasi-clocks",
            "../wasi-fs/wit/wasi-filesystem",
            "wit/wasdk-file-watching",
        ],
        imports: {
            default: trappable,
        },
        with: {
            "wasi:filesystem/types.descriptor": waos_bridge_wasi_fs::DescriptorObject,
        },
    });
}

use bindings::wasdk::file_watching::file_watching;
use bindings::wasi::filesystem::types::ErrorCode;

struct FileWatchingHost;

impl HasData for FileWatchingHost {
    type Data<'a> = FileWatchingView<'a>;
}

struct FileWatchingView<'a>(&'a mut ProcessHandle);

pub struct FileWatchingBridge;

impl Interface for FileWatchingBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        file_watching::add_to_linker::<_, FileWatchingHost>(linker, |wp| {
            FileWatchingView(wp.process_mut())
        })
    }
}

impl file_watching::Host for FileWatchingView<'_> {}

impl<T: Send + 'static> file_watching::HostWithStore<T> for FileWatchingHost {
    async fn watch(
        accessor: &Accessor<T, Self>,
        directory: Resource<DescriptorObject>,
        recursive: bool,
        latency_ms: u32,
    ) -> wasmtime::Result<Result<StreamReader<Vec<file_watching::Change>>, ErrorCode>> {
        let id = HandleId::from_raw(directory.rep());
        let node = accessor.with(|mut access| access.get().0.handles().get::<FsHandle>(id))?;
        let dir = match node.as_dir() {
            Ok(dir) => dir.clone(),
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        let latency = Duration::from_millis(u64::from(latency_ms));
        match dir.watch(recursive, latency).await {
            Ok(watch) => {
                let reader = accessor
                    .with(|mut access| StreamReader::new(&mut access, WatchProducer { watch }))?;
                Ok(Ok(reader))
            }
            Err(err) => Ok(Err(to_error_code(err))),
        }
    }
}

struct WatchProducer {
    watch: DirWatch,
}

impl<D> StreamProducer<D> for WatchProducer {
    type Item = Vec<file_watching::Change>;
    type Buffer = Option<Vec<file_watching::Change>>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        mut destination: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if destination.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        match Pin::new(&mut self.watch).poll_next(cx) {
            Poll::Ready(Some(batch)) => {
                let items = batch.into_iter().map(to_wit_change).collect();
                destination.set_buffer(Some(items));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(None) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

fn to_wit_change(change: FileChange) -> file_watching::Change {
    match change {
        FileChange::Created(p) => file_watching::Change::Created(p),
        FileChange::Modified(p) => file_watching::Change::Modified(p),
        FileChange::Removed(p) => file_watching::Change::Removed(p),
        FileChange::Renamed(a, b) => file_watching::Change::Renamed((a, b)),
        FileChange::Moved(p) => file_watching::Change::Moved(p),
        FileChange::Other(p) => file_watching::Change::Other(p),
        FileChange::Rescan(p) => file_watching::Change::Rescan(p),
    }
}

fn to_error_code(error: FileError) -> ErrorCode {
    match error {
        FileError::NotFound => ErrorCode::NoEntry,
        FileError::Exists => ErrorCode::Exist,
        FileError::NotDirectory => ErrorCode::NotDirectory,
        FileError::IsDirectory => ErrorCode::IsDirectory,
        FileError::NotEmpty => ErrorCode::NotEmpty,
        FileError::AccessDenied | FileError::Revoked => ErrorCode::NotPermitted,
        FileError::Invalid => ErrorCode::Invalid,
        FileError::NameTooLong => ErrorCode::NameTooLong,
        FileError::Loop => ErrorCode::Loop,
        FileError::FileTooLarge => ErrorCode::FileTooLarge,
        FileError::StorageFull => ErrorCode::InsufficientSpace,
        FileError::ReadOnlyFileSystem => ErrorCode::ReadOnly,
        FileError::Busy => ErrorCode::Busy,
        FileError::CrossDevice => ErrorCode::CrossDevice,
        FileError::Unsupported => ErrorCode::Unsupported,
        FileError::Io(reason) => ErrorCode::Other(Some(reason)),
    }
}
