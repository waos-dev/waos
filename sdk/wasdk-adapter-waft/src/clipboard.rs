//! `waft_embedder::Clipboard` backed by `wasdk::clipboard` and `wasdk::data_transfer`.

use std::rc::Rc;

use waft_embedder::{
    Clipboard, ClipboardError, ClipboardItem, ClipboardItemsFuture, ClipboardReadFuture,
    ClipboardWriteFuture, Content, CopyOptions, DataTransferItem, URI_LIST, file_uri,
};
use wasdk::{clipboard, data_transfer};

#[derive(Default)]
pub(crate) struct WasdkClipboard;

impl Clipboard for WasdkClipboard {
    fn items(&self) -> ClipboardItemsFuture {
        Box::pin(async move {
            clipboard::items()
                .await
                .into_iter()
                .map(|item| {
                    let mut types = item.types();
                    if item.has_file() && !types.iter().any(|t| t == URI_LIST) {
                        types.push(URI_LIST.to_owned());
                    }
                    Box::new(WasdkDataItem {
                        item: Rc::new(item),
                        types,
                    }) as Box<dyn DataTransferItem>
                })
                .collect()
        })
    }

    fn write(&self, items: Vec<ClipboardItem>, options: CopyOptions) -> ClipboardWriteFuture {
        Box::pin(async move {
            let drafts: Vec<data_transfer::DataDraft> = items
                .into_iter()
                .map(|item| {
                    let draft = data_transfer::DataDraft::new();
                    for (mime, content) in item.representations {
                        match content {
                            Content::Data(bytes) => draft.add_data(&mime, &bytes),
                            Content::File(path) => {
                                draft.add_file(&path.to_string_lossy());
                            }
                            Content::Promise(produce) => {
                                let mut stream = draft.add_promise(&mime);
                                wasdk::spawn(async move {
                                    while let Some(req) = stream.next().await {
                                        match produce().await {
                                            Some(bytes) => req.provide_bytes(&bytes),
                                            None => req.fail("clipboard promise produced no data"),
                                        }
                                    }
                                });
                            }
                            Content::FilePromise { name, .. } => {
                                let mut stream = draft.add_file_promise(&name);
                                wasdk::spawn(async move {
                                    while let Some(req) = stream.next().await {
                                        req.fail("file promises not yet implemented");
                                    }
                                });
                            }
                        }
                    }
                    draft
                })
                .collect();

            let opts = clipboard::CopyOptions::new();
            opts.set_sensitive(options.sensitive);
            opts.set_this_device_only(options.this_device_only);
            if let Some(dur) = options.expires_after {
                opts.set_expires_after(dur.as_nanos().min(u128::from(u64::MAX)) as u64);
            }

            clipboard::write(drafts, &opts)
                .await
                .map_err(map_transfer_error)
        })
    }
}

struct WasdkDataItem {
    item: Rc<data_transfer::DataItem>,
    types: Vec<String>,
}

impl DataTransferItem for WasdkDataItem {
    fn types(&self) -> &[String] {
        &self.types
    }

    fn read(&self, mime: &str) -> ClipboardReadFuture {
        let item = Rc::clone(&self.item);
        let mime = mime.to_owned();
        Box::pin(async move {
            if mime == URI_LIST && item.has_file() {
                let entry = item.open_file().await.map_err(map_transfer_error)?;
                let uri = file_uri(std::path::Path::new(&entry.path()));
                return Ok(uri.into_bytes());
            }
            let stream = item.read(mime).await.map_err(map_transfer_error)?;
            Ok(stream.collect().await)
        })
    }
}

fn map_transfer_error(err: data_transfer::TransferError) -> ClipboardError {
    match err {
        data_transfer::TransferError::Changed => ClipboardError::Changed,
        data_transfer::TransferError::NotFound => ClipboardError::NotFound,
        data_transfer::TransferError::Denied => ClipboardError::Failed("permission denied".into()),
        data_transfer::TransferError::Unsupported => ClipboardError::Failed("unsupported".into()),
        data_transfer::TransferError::Failed(msg) => ClipboardError::Failed(msg),
    }
}
