//! Deterministic in-memory `Clipboard` supporting multi-item, multi-MIME, generation-checked
//! `Changed` staleness, file entries, per-representation delayed `Promise` channels (both single
//! buffer and chunked streaming), and `flush()`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{oneshot, watch};
use waos_cap_files::ExternalTarget;

use crate::{
    Clipboard, CopyOptions, DataContent, DataDraft, DataItem, DataRequest, DraftFile, TransferError,
};

struct StoredItem {
    representations: Vec<(String, DataContent)>,
    file: Option<PathBuf>,
}

struct ClipboardState {
    generation: u64,
    items: Vec<StoredItem>,
    options: CopyOptions,
}

/// Deterministic in-memory `Clipboard` for headless unit and E2E tests.
pub struct SimulatedClipboard {
    state: Arc<Mutex<ClipboardState>>,
    changes_tx: watch::Sender<u64>,
}

impl Default for SimulatedClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedClipboard {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ClipboardState {
                generation: 0,
                items: Vec::new(),
                options: CopyOptions::default(),
            })),
            changes_tx: watch::Sender::new(0),
        }
    }

    /// Last `CopyOptions` written to this clipboard.
    pub fn last_options(&self) -> CopyOptions {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).options
    }

    /// Directly replaces the clipboard with immediate UTF-8 text (convenience for tests).
    pub fn set_text(&self, text: &str) {
        let mut draft = DataDraft::new();
        draft.add_data("text/plain", text.as_bytes().to_vec());
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.generation += 1;
        st.items = vec![StoredItem {
            representations: draft.representations,
            file: None,
        }];
        st.options = CopyOptions::default();
        drop(st);
        self.changes_tx.send_modify(|rev| *rev += 1);
    }

    /// Directly replaces the clipboard with a host file or directory reference (plus text name).
    pub fn set_file(&self, host_path: impl Into<PathBuf>) {
        let host_path = host_path.into();
        let name = host_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .as_bytes()
            .to_vec();
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.generation += 1;
        st.items = vec![StoredItem {
            representations: vec![("text/plain".to_owned(), DataContent::Data(name))],
            file: Some(host_path),
        }];
        st.options = CopyOptions::default();
        drop(st);
        self.changes_tx.send_modify(|rev| *rev += 1);
    }
}

type PromiseReply = oneshot::Sender<Result<Vec<u8>, String>>;

struct SimulatedRequestState {
    chunks: Vec<u8>,
    reply: Option<PromiseReply>,
}

struct SimulatedRequest {
    state: Mutex<SimulatedRequestState>,
}

impl SimulatedRequest {
    fn new(reply: PromiseReply) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SimulatedRequestState {
                chunks: Vec::new(),
                reply: Some(reply),
            }),
        })
    }
}

impl DataRequest for SimulatedRequest {
    fn provide_bytes(&self, bytes: Vec<u8>) {
        if let Some(tx) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reply
            .take()
        {
            let _ = tx.send(Ok(bytes));
        }
    }

    fn push_chunk(&self, chunk: Vec<u8>) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if st.reply.is_none() {
            return false;
        }
        st.chunks.extend_from_slice(&chunk);
        true
    }

    fn finish_stream(&self, result: Result<(), String>) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(tx) = st.reply.take() else {
            return;
        };
        let bytes = std::mem::take(&mut st.chunks);
        let _ = tx.send(result.map(|()| bytes));
    }

    fn fail(&self, reason: String) {
        if let Some(tx) = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reply
            .take()
        {
            let _ = tx.send(Err(reason));
        }
    }
}

struct SimulatedItem {
    state: Arc<Mutex<ClipboardState>>,
    generation: u64,
    index: usize,
    types: Vec<String>,
    has_file: bool,
}

#[async_trait]
impl DataItem for SimulatedItem {
    fn types(&self) -> Vec<String> {
        self.types.clone()
    }

    fn has_file(&self) -> bool {
        self.has_file
    }

    async fn read(&self, mime: &str) -> Result<Vec<u8>, TransferError> {
        let request = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.generation != self.generation {
                return Err(TransferError::Changed);
            }
            let item = st.items.get(self.index).ok_or(TransferError::Changed)?;
            let (_, content) = item
                .representations
                .iter()
                .find(|(t, _)| t == mime)
                .ok_or(TransferError::NotFound)?;
            match content {
                DataContent::Data(bytes) => return Ok(bytes.clone()),
                DataContent::Promise(tx) => {
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if tx.send(SimulatedRequest::new(reply_tx)).is_err() {
                        return Err(TransferError::Failed("promise closed".to_owned()));
                    }
                    reply_rx
                }
            }
        };

        match request.await {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(reason)) => Err(TransferError::Failed(reason)),
            Err(_) => Err(TransferError::Failed(
                "promise request dropped without reply".to_owned(),
            )),
        }
    }

    async fn open_file(&self) -> Result<ExternalTarget, TransferError> {
        let path = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.generation != self.generation {
                return Err(TransferError::Changed);
            }
            let item = st.items.get(self.index).ok_or(TransferError::Changed)?;
            item.file.clone().ok_or(TransferError::NotFound)?
        };
        let target = if path.is_dir() {
            ExternalTarget::host_dir(&path, false)
        } else {
            ExternalTarget::host_file(&path, false)
        };
        target.map_err(|e| TransferError::Failed(e.to_string()))
    }
}

#[async_trait]
impl Clipboard for SimulatedClipboard {
    async fn items(&self) -> Vec<Arc<dyn DataItem>> {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let generation = st.generation;
        st.items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let types = item
                    .representations
                    .iter()
                    .map(|(mime, _)| mime.clone())
                    .collect();
                Arc::new(SimulatedItem {
                    state: self.state.clone(),
                    generation,
                    index,
                    types,
                    has_file: item.file.is_some(),
                }) as Arc<dyn DataItem>
            })
            .collect()
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes_tx.subscribe()
    }

    async fn write(
        &self,
        items: Vec<DataDraft>,
        options: CopyOptions,
    ) -> Result<(), TransferError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.generation += 1;
            st.items = items
                .into_iter()
                .map(|d| StoredItem {
                    representations: d.representations,
                    file: d.file.and_then(draft_file_to_path),
                })
                .collect();
            st.options = options;
        }
        self.changes_tx.send_modify(|rev| *rev += 1);
        Ok(())
    }

    async fn flush(&self) {
        let (generation, pending) = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let mut pending = Vec::new();
            for (index, item) in st.items.iter().enumerate() {
                for (rep_idx, (_, content)) in item.representations.iter().enumerate() {
                    if let DataContent::Promise(tx) = content {
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if tx.send(SimulatedRequest::new(reply_tx)).is_ok() {
                            pending.push((index, rep_idx, reply_rx));
                        }
                    }
                }
            }
            (st.generation, pending)
        };

        for (index, rep_idx, reply_rx) in pending {
            if let Ok(Ok(bytes)) = reply_rx.await {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if st.generation != generation {
                    return;
                }
                if let Some(item) = st.items.get_mut(index)
                    && let Some((_, slot)) = item.representations.get_mut(rep_idx)
                {
                    *slot = DataContent::Data(bytes);
                }
            }
        }
    }
}

fn draft_file_to_path(file: DraftFile) -> Option<PathBuf> {
    match file {
        DraftFile::Existing(path) => Some(PathBuf::from(path)),
        DraftFile::Promised { name, .. } => Some(PathBuf::from(format!("/tmp/{name}"))),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use waos_kernel::RevokeGate;

    use super::*;
    use crate::{ClipboardReadHandle, ClipboardWriteHandle};

    #[tokio::test]
    async fn read_write_multi_mime_file_staleness_and_revocation() {
        let sim = Arc::new(SimulatedClipboard::new());
        let read_gate = RevokeGate::new();
        let write_gate = RevokeGate::new();
        let reader = ClipboardReadHandle::new(sim.clone(), read_gate.token());
        let writer = ClipboardWriteHandle::new(sim.clone(), write_gate.token());

        let mut changes = reader.subscribe_changes().unwrap();

        let mut draft = DataDraft::new();
        draft.add_data("text/html", b"<b>hi</b>".to_vec());
        draft.add_data("text/plain", b"old".to_vec());
        // Duplicate MIME replaces the prior value cleanly.
        draft.add_data("text/plain", b"hi".to_vec());
        let opts = CopyOptions {
            sensitive: true,
            this_device_only: true,
            expires_after: Some(Duration::from_secs(30)),
        };
        writer.write(vec![draft], opts).await.unwrap();

        assert_eq!(changes.next().await, Some(()));
        assert_eq!(sim.last_options(), opts);

        let items = reader.items().await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].types(), vec!["text/html", "text/plain"]);
        assert!(!items[0].has_file());
        assert_eq!(items[0].read("text/plain").await.unwrap(), b"hi");
        assert_eq!(
            items[0].read("image/png").await,
            Err(TransferError::NotFound)
        );
        assert!(matches!(
            items[0].open_file().await,
            Err(TransferError::NotFound)
        ));

        // Replacing with a file entry exposes both text and `open_file()`, invalidating old items.
        let tmp = std::env::temp_dir().join(format!("waos-cb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let song = tmp.join("song.flac");
        std::fs::write(&song, b"flac").unwrap();
        sim.set_file(&song);
        assert_eq!(changes.next().await, Some(()));
        assert_eq!(
            items[0].read("text/plain").await,
            Err(TransferError::Changed)
        );

        let file_items = reader.items().await.unwrap();
        assert!(file_items[0].has_file());
        let target = file_items[0].open_file().await.unwrap();
        assert_eq!(target.display_name, "song.flac");
        assert!(!target.is_directory());
        assert_eq!(
            file_items[0].read("text/plain").await.unwrap(),
            b"song.flac"
        );
        let _ = std::fs::remove_dir_all(&tmp);

        // Revoking read ends `watch-clipboard` without affecting write.
        let waiter = tokio::spawn(async move { changes.next().await });
        tokio::task::yield_now().await;
        read_gate.revoke();
        assert_eq!(waiter.await.unwrap(), None);
        assert!(reader.items().await.is_err());

        let mut second = DataDraft::new();
        second.add_data("text/plain", b"still writable".to_vec());
        writer
            .write(vec![second], CopyOptions::default())
            .await
            .unwrap();

        write_gate.revoke();
        assert!(writer.write(vec![], CopyOptions::default()).await.is_err());
    }

    #[tokio::test]
    async fn promised_representation_supports_bytes_stream_overwrite_and_flush() {
        let sim = Arc::new(SimulatedClipboard::new());
        let read_gate = RevokeGate::new();
        let write_gate = RevokeGate::new();
        let reader = ClipboardReadHandle::new(sim.clone(), read_gate.token());
        let writer = ClipboardWriteHandle::new(sim.clone(), write_gate.token());

        let mut draft = DataDraft::new();
        let mut replaced_rx = draft.add_promise("text/plain");
        // Overwriting the same MIME drops the first sender immediately.
        let mut requests = draft.add_promise("text/plain");
        assert!(replaced_rx.recv().await.is_none());

        writer
            .write(vec![draft], CopyOptions::default())
            .await
            .unwrap();

        let producer = tokio::spawn(async move {
            let req = requests.recv().await.unwrap();
            assert!(req.push_chunk(b"lazy ".to_vec()));
            assert!(req.push_chunk(b"stream".to_vec()));
            req.finish_stream(Ok(()));

            let flush_req = requests.recv().await.unwrap();
            flush_req.provide_bytes(b"flushed bytes".to_vec());

            assert!(requests.recv().await.is_none());
        });

        let items = reader.items().await.unwrap();
        assert_eq!(items[0].read("text/plain").await.unwrap(), b"lazy stream");

        writer.flush().await.unwrap();
        producer.await.unwrap();

        assert_eq!(items[0].read("text/plain").await.unwrap(), b"flushed bytes");
    }
}
