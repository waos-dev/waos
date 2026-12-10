//! WASI 0.3 stream adapters backed by rights-checked & revocable `FileHandle` / `DirHandle`.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::sync::oneshot;
use waos_cap_files::{DirHandle, Entry, FileError, FileHandle};
use wasmtime::component::{
    Destination, Source, StreamConsumer, StreamProducer, StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, StoreContextMut};

use super::convert::{to_descriptor_type as descriptor_type, to_error_code as error_code};
use super::{DirectoryEntry, ErrorCode};

const CHUNK: usize = 64 * 1024;
type Pending<T> = Pin<Box<dyn Future<Output = Result<T, FileError>> + Send>>;

struct Ending(Option<oneshot::Sender<Result<(), ErrorCode>>>);

impl Ending {
    fn end(&mut self, ended: Result<(), ErrorCode>) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(ended);
        }
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.end(Ok(()));
    }
}

pub(super) struct FileReader {
    file: FileHandle,
    offset: u64,
    reading: Option<Pending<Vec<u8>>>,
    ending: Ending,
}

impl FileReader {
    pub(super) fn new(
        file: FileHandle,
        offset: u64,
        ending: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            file,
            offset,
            reading: None,
            ending: Ending(Some(ending)),
        }
    }
}

impl<D> StreamProducer<D> for FileReader {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        mut destination: Destination<'a, u8, VecBuffer<u8>>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if destination.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let me = &mut *self;
        let file = me.file.clone();
        let offset = me.offset;
        let reading = me
            .reading
            .get_or_insert_with(|| Box::pin(async move { file.read(offset, CHUNK).await }));
        let read = match reading.as_mut().poll(cx) {
            Poll::Pending if finish => {
                me.reading = None;
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            Poll::Pending => return Poll::Pending,
            Poll::Ready(read) => read,
        };
        me.reading = None;
        match read {
            Ok(bytes) if bytes.is_empty() => Poll::Ready(Ok(StreamResult::Dropped)),
            Ok(bytes) => {
                me.offset += bytes.len() as u64;
                destination.set_buffer(VecBuffer::from(bytes));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(error) => {
                me.ending.end(Err(error_code(error)));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Placement {
    At(u64),
    End,
}

pub(super) struct FileWriter {
    file: FileHandle,
    placement: Placement,
    writing: Option<(Pending<()>, usize)>,
    ending: Ending,
}

impl FileWriter {
    pub(super) fn new(
        file: FileHandle,
        placement: Placement,
        ending: oneshot::Sender<Result<(), ErrorCode>>,
    ) -> Self {
        Self {
            file,
            placement,
            writing: None,
            ending: Ending(Some(ending)),
        }
    }
}

impl<D> StreamConsumer<D> for FileWriter {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        source: Source<'_, u8>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut source = source.as_direct(store);
        let me = &mut *self;
        if me.writing.is_none() {
            let bytes = source.remaining()?;
            if bytes.is_empty() {
                return Poll::Ready(Ok(StreamResult::Completed));
            }
            if finish {
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            let chunk = bytes[..bytes.len().min(CHUNK)].to_vec();
            let length = chunk.len();
            let file = me.file.clone();
            let placement = me.placement;
            let write: Pending<()> = Box::pin(async move {
                match placement {
                    Placement::At(offset) => file.write(offset, chunk).await,
                    Placement::End => file.append(chunk).await,
                }
            });
            me.writing = Some((write, length));
        }
        let (writing, length) = me.writing.as_mut().expect("write in flight");
        let written = std::task::ready!(writing.as_mut().poll(cx));
        let length = *length;
        me.writing = None;
        match written {
            Ok(()) => {
                source.mark_read(length);
                if let Placement::At(offset) = &mut me.placement {
                    *offset += length as u64;
                }
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(error) => {
                me.ending.end(Err(error_code(error)));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}

pub(super) struct EntriesReader {
    dir: DirHandle,
    listing: Option<Pending<Vec<Entry>>>,
    entries: Option<Vec<Entry>>,
    ending: Ending,
}

impl EntriesReader {
    pub(super) fn new(dir: DirHandle, ending: oneshot::Sender<Result<(), ErrorCode>>) -> Self {
        Self {
            dir,
            listing: None,
            entries: None,
            ending: Ending(Some(ending)),
        }
    }
}

impl<D> StreamProducer<D> for EntriesReader {
    type Item = DirectoryEntry;
    type Buffer = Option<DirectoryEntry>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        mut destination: Destination<'a, DirectoryEntry, Option<DirectoryEntry>>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if destination.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let me = &mut *self;
        if me.entries.is_none() {
            let dir = me.dir.clone();
            let listing = me
                .listing
                .get_or_insert_with(|| Box::pin(async move { dir.entries().await }));
            let listed = match listing.as_mut().poll(cx) {
                Poll::Pending if finish => {
                    me.listing = None;
                    return Poll::Ready(Ok(StreamResult::Cancelled));
                }
                Poll::Pending => return Poll::Pending,
                Poll::Ready(listed) => listed,
            };
            me.listing = None;
            match listed {
                Ok(mut entries) => {
                    entries.reverse();
                    me.entries = Some(entries);
                }
                Err(error) => {
                    me.ending.end(Err(error_code(error)));
                    return Poll::Ready(Ok(StreamResult::Dropped));
                }
            }
        }
        match me.entries.as_mut().and_then(Vec::pop) {
            Some(entry) => {
                destination.set_buffer(Some(DirectoryEntry {
                    type_: descriptor_type(entry.kind),
                    name: entry.name,
                }));
                Poll::Ready(Ok(StreamResult::Completed))
            }
            None => Poll::Ready(Ok(StreamResult::Dropped)),
        }
    }
}
