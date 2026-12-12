//! `waos_cap_files::{File, Directory}` adapters over Waft's non-`Send` `PickedFile` /
//! `PickedFolder` handles (`FileHandle`, `FileStream`, `FolderHandle`).
//!
//! Used on sandboxed platforms like Android (SAF `content://` documents & trees) where the OS
//! grants capability handles instead of direct filesystem paths. Each handle lives on the Waft
//! main thread inside a lightweight `app.spawn` actor and serves `Send + Sync` guest requests
//! over typed channels.

use std::any::Any;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use waft::App;
use waft_embedder::{
    EntryKind, FileHandle as WaftFileHandle, FolderHandle as WaftFolderHandle, PickedFile,
    PickedFolder,
};
use waos_cap_files::{
    DirRights, Directory, Entry, ExternalTarget, File, FileError, HostDirectory, Kind, Metadata,
    Node, OpenOptions,
};

/// Upper bound on a single guest read allocation to keep malicious/buggy requests bounded.
const MAX_READ_BYTES: usize = 4 * 1024 * 1024;
const VIRTUAL_DEV_ID: u64 = 0x7761_6f73_6864; // "waoshd"

static NEXT_INO: AtomicU64 = AtomicU64::new(1);

fn next_identity() -> (u64, u64) {
    (VIRTUAL_DEV_ID, NEXT_INO.fetch_add(1, Ordering::Relaxed))
}

fn dir_rights(writable: bool) -> DirRights {
    if writable {
        DirRights::READ_WRITE
    } else {
        DirRights::READ_ONLY
    }
}

/// Converts a Waft [`PickedFile`] into a mountable [`ExternalTarget`] on the Waft main thread.
pub(crate) async fn picked_file_to_target(
    cx: &waft::AsyncApp,
    picked: PickedFile,
    writable: bool,
) -> Result<ExternalTarget, String> {
    match picked {
        PickedFile::Path(path) => ExternalTarget::host_file(&path, writable)
            .map(|target| crate::os::attach_persistent_mount(target, &path, false))
            .map_err(|e| format!("failed to open picked file: {e}")),
        PickedFile::Handle(handle) => {
            let name = sanitize_display_name(handle.name(), "file");
            let file = cx.update(|app| spawn_handle_file(app, handle));
            Ok(ExternalTarget::ephemeral_file(
                name,
                file,
                dir_rights(writable),
            ))
        }
        PickedFile::Stream(stream) => {
            let name = sanitize_display_name(stream.name(), "file");
            let bytes = stream
                .read_all()
                .await
                .map_err(|e| format!("failed to read picked stream: {e}"))?;
            let file: Arc<dyn File> = Arc::new(BufferedFile::new(bytes));
            Ok(ExternalTarget::ephemeral_file(
                name,
                file,
                DirRights::READ_ONLY,
            ))
        }
    }
}

/// Converts a Waft [`PickedFolder`] into a mountable [`ExternalTarget`] on the Waft main thread.
pub(crate) fn picked_folder_to_target(
    cx: &waft::AsyncApp,
    picked: PickedFolder,
    writable: bool,
) -> Result<ExternalTarget, String> {
    match picked {
        PickedFolder::Path(path) => ExternalTarget::host_dir(&path, writable)
            .map(|target| crate::os::attach_persistent_mount(target, &path, true))
            .map_err(|e| format!("failed to open picked folder: {e}")),
        PickedFolder::Handle(handle) => {
            let name = sanitize_display_name(handle.name(), "folder");
            let dir = cx.update(|app| spawn_handle_dir(app, handle));
            Ok(ExternalTarget::ephemeral_dir(
                name,
                dir,
                dir_rights(writable),
            ))
        }
    }
}

fn sanitize_display_name(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." || trimmed.contains('/') {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Read-only in-memory [`File`] backing a one-shot [`WaftFileStream`] (e.g. Android SAF pipe).
struct BufferedFile {
    bytes: Arc<[u8]>,
    identity: (u64, u64),
}

impl BufferedFile {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: Arc::from(bytes),
            identity: next_identity(),
        }
    }
}

#[async_trait]
impl File for BufferedFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        let len = self.bytes.len();
        let Ok(start) = usize::try_from(offset) else {
            return Ok(Vec::new());
        };
        if start >= len || length == 0 {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(length.min(MAX_READ_BYTES)).min(len);
        Ok(self.bytes[start..end].to_vec())
    }

    async fn write(&self, _offset: u64, _bytes: Vec<u8>) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn append(&self, _bytes: Vec<u8>) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        Ok(Metadata {
            kind: Kind::File,
            size: self.bytes.len() as u64,
            links: 1,
            accessed: None,
            modified: None,
            identity: self.identity,
        })
    }

    async fn set_size(&self, _size: u64) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }
}

enum FileOp {
    Read {
        offset: u64,
        length: usize,
        reply: oneshot::Sender<Result<Vec<u8>, FileError>>,
    },
    Write {
        offset: u64,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<(), FileError>>,
    },
    Append {
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<(), FileError>>,
    },
    Stat {
        reply: oneshot::Sender<Result<Metadata, FileError>>,
    },
    SetSize {
        size: u64,
        reply: oneshot::Sender<Result<(), FileError>>,
    },
}

/// `Send + Sync` proxy to a Waft [`WaftFileHandle`] living on the Waft main thread.
struct HandleFile {
    tx: mpsc::UnboundedSender<FileOp>,
}

fn spawn_handle_file(app: &mut App, handle: Box<dyn WaftFileHandle>) -> Arc<dyn File> {
    let (tx, mut rx) = mpsc::unbounded_channel::<FileOp>();
    let identity = next_identity();
    app.spawn(async move |_cx| {
        while let Some(op) = rx.recv().await {
            match op {
                FileOp::Read {
                    offset,
                    length,
                    reply,
                } => {
                    let res = read_handle(&*handle, offset, length).await;
                    let _ = reply.send(res);
                }
                FileOp::Write {
                    offset,
                    bytes,
                    reply,
                } => {
                    let res = write_handle(&*handle, offset, &bytes).await;
                    let _ = reply.send(res);
                }
                FileOp::Append { bytes, reply } => {
                    let res = append_handle(&*handle, &bytes).await;
                    let _ = reply.send(res);
                }
                FileOp::Stat { reply } => {
                    let res = handle
                        .size()
                        .await
                        .map(|size| file_metadata(size, identity))
                        .map_err(FileError::from);
                    let _ = reply.send(res);
                }
                FileOp::SetSize { size, reply } => {
                    let res = set_size_handle(&*handle, size).await;
                    let _ = reply.send(res);
                }
            }
        }
    });
    Arc::new(HandleFile { tx })
}

async fn read_handle(
    handle: &dyn WaftFileHandle,
    offset: u64,
    length: usize,
) -> Result<Vec<u8>, FileError> {
    let want = length.min(MAX_READ_BYTES);
    if want == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0u8; want];
    let n = handle.read_at(offset, &mut buf).await?;
    buf.truncate(n);
    Ok(buf)
}

async fn write_handle(
    handle: &dyn WaftFileHandle,
    offset: u64,
    bytes: &[u8],
) -> Result<(), FileError> {
    let open = handle.open_write().ok_or(FileError::ReadOnlyFileSystem)?;
    let mut writer = open.await?;
    writer.write_at(offset, bytes).await?;
    writer.finish().await?;
    Ok(())
}

async fn append_handle(handle: &dyn WaftFileHandle, bytes: &[u8]) -> Result<(), FileError> {
    let size = handle.size().await?;
    write_handle(handle, size, bytes).await
}

async fn set_size_handle(handle: &dyn WaftFileHandle, size: u64) -> Result<(), FileError> {
    let open = handle.open_write().ok_or(FileError::ReadOnlyFileSystem)?;
    let mut writer = open.await?;
    writer.set_len(size).await?;
    writer.finish().await?;
    Ok(())
}

fn file_metadata(size: u64, identity: (u64, u64)) -> Metadata {
    Metadata {
        kind: Kind::File,
        size,
        links: 1,
        accessed: None,
        modified: None,
        identity,
    }
}

fn dir_metadata(identity: (u64, u64)) -> Metadata {
    Metadata {
        kind: Kind::Directory,
        size: 0,
        links: 1,
        accessed: None,
        modified: None,
        identity,
    }
}

#[async_trait]
impl File for HandleFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(FileOp::Read {
                offset,
                length,
                reply,
            })
            .map_err(|_| FileError::Io("host file handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host file handle closed".to_owned())))
    }

    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(FileOp::Write {
                offset,
                bytes,
                reply,
            })
            .map_err(|_| FileError::Io("host file handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host file handle closed".to_owned())))
    }

    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(FileOp::Append { bytes, reply })
            .map_err(|_| FileError::Io("host file handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host file handle closed".to_owned())))
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(FileOp::Stat { reply })
            .map_err(|_| FileError::Io("host file handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host file handle closed".to_owned())))
    }

    async fn set_size(&self, size: u64) -> Result<(), FileError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(FileOp::SetSize { size, reply })
            .map_err(|_| FileError::Io("host file handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host file handle closed".to_owned())))
    }
}

enum DirOp {
    Entries {
        reply: oneshot::Sender<Result<Vec<Entry>, FileError>>,
    },
    Open {
        segments: Vec<String>,
        options: OpenOptions,
        reply: oneshot::Sender<Result<Node, FileError>>,
    },
    Stat {
        segments: Vec<String>,
        reply: oneshot::Sender<Result<Metadata, FileError>>,
    },
    CreateDir {
        segments: Vec<String>,
        reply: oneshot::Sender<Result<(), FileError>>,
    },
}

/// `Send + Sync` proxy to a Waft [`WaftFolderHandle`] living on the Waft main thread.
struct HandleDirectory {
    tx: mpsc::UnboundedSender<DirOp>,
    identity: (u64, u64),
}

fn spawn_handle_dir(app: &mut App, folder: Box<dyn WaftFolderHandle>) -> Arc<dyn Directory> {
    let (tx, mut rx) = mpsc::unbounded_channel::<DirOp>();
    let identity = next_identity();
    app.spawn(async move |cx| {
        while let Some(op) = rx.recv().await {
            match op {
                DirOp::Entries { reply } => {
                    let res = list_folder(&*folder).await;
                    let _ = reply.send(res);
                }
                DirOp::Open {
                    segments,
                    options,
                    reply,
                } => {
                    let res = open_in_folder(&*folder, &segments, options, cx).await;
                    let _ = reply.send(res);
                }
                DirOp::Stat { segments, reply } => {
                    let res = stat_in_folder(&*folder, &segments, identity).await;
                    let _ = reply.send(res);
                }
                DirOp::CreateDir { segments, reply } => {
                    let res = create_dir_in_folder(&*folder, &segments).await;
                    let _ = reply.send(res);
                }
            }
        }
    });
    Arc::new(HandleDirectory { tx, identity })
}

async fn list_folder(folder: &dyn WaftFolderHandle) -> Result<Vec<Entry>, FileError> {
    let items = folder.entries().await?;
    Ok(items
        .into_iter()
        .map(|entry| Entry {
            name: entry.name,
            kind: match entry.kind {
                EntryKind::File => Kind::File,
                EntryKind::Folder => Kind::Directory,
            },
        })
        .collect())
}

enum WalkedFolder<'a> {
    Root(&'a dyn WaftFolderHandle),
    Owned(Box<dyn WaftFolderHandle>),
    Host(HostDirectory, String),
}

async fn walk_to_parent<'a>(
    root: &'a dyn WaftFolderHandle,
    parents: &[String],
) -> Result<WalkedFolder<'a>, FileError> {
    if parents.is_empty() {
        return Ok(WalkedFolder::Root(root));
    }
    let mut current: Option<Box<dyn WaftFolderHandle>> = None;
    for (idx, seg) in parents.iter().enumerate() {
        let folder: &dyn WaftFolderHandle = match &current {
            Some(boxed) => &**boxed,
            None => root,
        };
        match folder.open_folder(seg).await? {
            PickedFolder::Handle(next) => current = Some(next),
            PickedFolder::Path(path) => {
                let dir = HostDirectory::open(&path)?;
                let rest = parents[idx + 1..].join("/");
                return Ok(WalkedFolder::Host(dir, rest));
            }
        }
    }
    Ok(WalkedFolder::Owned(
        current.expect("parents is non-empty so current is populated"),
    ))
}

async fn open_in_folder(
    root: &dyn WaftFolderHandle,
    segments: &[String],
    options: OpenOptions,
    cx: &waft::AsyncApp,
) -> Result<Node, FileError> {
    let Some((leaf, parents)) = segments.split_last() else {
        return Err(FileError::Invalid);
    };
    let walked = walk_to_parent(root, parents).await?;
    let parent: &dyn WaftFolderHandle = match &walked {
        WalkedFolder::Root(r) => *r,
        WalkedFolder::Owned(b) => &**b,
        WalkedFolder::Host(dir, prefix) => {
            let rel = if prefix.is_empty() {
                leaf.clone()
            } else {
                format!("{prefix}/{leaf}")
            };
            return dir.open(&rel, options).await;
        }
    };

    if options.directory {
        if options.write || options.create || options.truncate {
            return Err(FileError::IsDirectory);
        }
        return match parent.open_folder(leaf).await {
            Ok(picked) => Ok(Node::Directory(picked_folder_to_dir(picked, cx)?)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if parent.open_file(leaf).await.is_ok() {
                    Err(FileError::NotDirectory)
                } else {
                    Err(FileError::NotFound)
                }
            }
            Err(err) => Err(FileError::from(err)),
        };
    }

    if options.create && options.exclusive {
        let existing = parent.entries().await?;
        if existing.iter().any(|e| e.name == *leaf) {
            return Err(FileError::Exists);
        }
        let create = parent
            .create_file(leaf)
            .ok_or(FileError::ReadOnlyFileSystem)?;
        let picked = create.await?;
        return Ok(Node::File(picked_file_to_file(picked, cx).await?));
    }

    match parent.open_file(leaf).await {
        Ok(picked) => {
            let file = picked_file_to_file(picked, cx).await?;
            if options.truncate {
                file.set_size(0).await?;
            }
            Ok(Node::File(file))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if options.create {
                let create = parent
                    .create_file(leaf)
                    .ok_or(FileError::ReadOnlyFileSystem)?;
                let picked = create.await?;
                Ok(Node::File(picked_file_to_file(picked, cx).await?))
            } else if let Ok(folder) = parent.open_folder(leaf).await {
                if options.write || options.truncate {
                    Err(FileError::IsDirectory)
                } else {
                    Ok(Node::Directory(picked_folder_to_dir(folder, cx)?))
                }
            } else {
                Err(FileError::NotFound)
            }
        }
        Err(err) if err.kind() == io::ErrorKind::IsADirectory => {
            if options.write || options.truncate {
                return Err(FileError::IsDirectory);
            }
            let folder = parent.open_folder(leaf).await?;
            Ok(Node::Directory(picked_folder_to_dir(folder, cx)?))
        }
        Err(err) => Err(FileError::from(err)),
    }
}

async fn stat_in_folder(
    root: &dyn WaftFolderHandle,
    segments: &[String],
    root_identity: (u64, u64),
) -> Result<Metadata, FileError> {
    let Some((leaf, parents)) = segments.split_last() else {
        return Ok(dir_metadata(root_identity));
    };
    let walked = walk_to_parent(root, parents).await?;
    let parent: &dyn WaftFolderHandle = match &walked {
        WalkedFolder::Root(r) => *r,
        WalkedFolder::Owned(b) => &**b,
        WalkedFolder::Host(dir, prefix) => {
            let rel = if prefix.is_empty() {
                leaf.clone()
            } else {
                format!("{prefix}/{leaf}")
            };
            return dir.stat(&rel, true).await;
        }
    };

    let entries = parent.entries().await?;
    let entry = entries
        .into_iter()
        .find(|e| e.name == *leaf)
        .ok_or(FileError::NotFound)?;
    match entry.kind {
        EntryKind::Folder => Ok(dir_metadata(next_identity())),
        EntryKind::File => match parent.open_file(leaf).await? {
            PickedFile::Handle(h) => Ok(file_metadata(h.size().await?, next_identity())),
            PickedFile::Stream(s) => {
                let bytes = s.read_all().await?;
                Ok(file_metadata(bytes.len() as u64, next_identity()))
            }
            PickedFile::Path(path) => {
                let meta = std::fs::metadata(&path)?;
                Ok(file_metadata(meta.len(), next_identity()))
            }
        },
    }
}

async fn create_dir_in_folder(
    root: &dyn WaftFolderHandle,
    segments: &[String],
) -> Result<(), FileError> {
    let Some((leaf, parents)) = segments.split_last() else {
        return Err(FileError::Exists);
    };
    let walked = walk_to_parent(root, parents).await?;
    let parent: &dyn WaftFolderHandle = match &walked {
        WalkedFolder::Root(r) => *r,
        WalkedFolder::Owned(b) => &**b,
        WalkedFolder::Host(dir, prefix) => {
            let rel = if prefix.is_empty() {
                leaf.clone()
            } else {
                format!("{prefix}/{leaf}")
            };
            return dir.create_directory(&rel).await;
        }
    };
    let create = parent
        .create_folder(leaf)
        .ok_or(FileError::ReadOnlyFileSystem)?;
    let _ = create.await?;
    Ok(())
}

async fn picked_file_to_file(
    picked: PickedFile,
    cx: &waft::AsyncApp,
) -> Result<Arc<dyn File>, FileError> {
    match picked {
        PickedFile::Handle(handle) => Ok(cx.update(|app| spawn_handle_file(app, handle))),
        PickedFile::Stream(stream) => {
            let bytes = stream.read_all().await?;
            Ok(Arc::new(BufferedFile::new(bytes)))
        }
        PickedFile::Path(path) => {
            let target = ExternalTarget::host_file(&path, true)?;
            match target
                .dir
                .open(
                    target.file_name.as_deref().unwrap_or(""),
                    OpenOptions {
                        read: true,
                        write: true,
                        ..Default::default()
                    },
                )
                .await?
            {
                Node::File(f) => Ok(f),
                Node::Directory(_) => Err(FileError::IsDirectory),
            }
        }
    }
}

fn picked_folder_to_dir(
    picked: PickedFolder,
    cx: &waft::AsyncApp,
) -> Result<Arc<dyn Directory>, FileError> {
    match picked {
        PickedFolder::Handle(handle) => Ok(cx.update(|app| spawn_handle_dir(app, handle))),
        PickedFolder::Path(path) => Ok(Arc::new(HostDirectory::open(&path)?)),
    }
}

/// Splits a guest-relative path into clean single-name segments, rejecting traversal (`..`)
/// and leading `/` escapes.
fn split_segments(path: &str) -> Result<Vec<String>, FileError> {
    if path.starts_with('/') {
        return Err(FileError::AccessDenied);
    }
    let mut out = Vec::new();
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(FileError::AccessDenied);
        }
        out.push(seg.to_owned());
    }
    Ok(out)
}

#[async_trait]
impl Directory for HandleDirectory {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let segments = split_segments(path)?;
        if segments.is_empty() {
            if options.write || options.create || options.truncate {
                return Err(FileError::IsDirectory);
            }
            return Ok(Node::Directory(Arc::new(Self {
                tx: self.tx.clone(),
                identity: self.identity,
            })));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(DirOp::Open {
                segments,
                options,
                reply,
            })
            .map_err(|_| FileError::Io("host folder handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host folder handle closed".to_owned())))
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(DirOp::Entries { reply })
            .map_err(|_| FileError::Io("host folder handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host folder handle closed".to_owned())))
    }

    async fn stat(&self, path: &str, _follow_links: bool) -> Result<Metadata, FileError> {
        let segments = split_segments(path)?;
        if segments.is_empty() {
            return Ok(dir_metadata(self.identity));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(DirOp::Stat { segments, reply })
            .map_err(|_| FileError::Io("host folder handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host folder handle closed".to_owned())))
    }

    async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        let segments = split_segments(path)?;
        if segments.is_empty() {
            return Err(FileError::Exists);
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(DirOp::CreateDir { segments, reply })
            .map_err(|_| FileError::Io("host folder handle closed".to_owned()))?;
        rx.await
            .unwrap_or_else(|_| Err(FileError::Io("host folder handle closed".to_owned())))
    }

    async fn remove_directory(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::Unsupported)
    }

    async fn remove_file(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::Unsupported)
    }

    async fn rename_to(
        &self,
        _from: &str,
        _to_dir: &dyn Directory,
        _to: &str,
    ) -> Result<(), FileError> {
        Err(FileError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use waft::testing::WidgetTester;
    use waft_embedder::{
        FileFinishFuture, FileOpenFuture, FileReadFuture, FileSizeFuture,
        FileStream as WaftFileStream, FileWriteFuture, FileWriter, FolderEntriesFuture,
        FolderEntry,
    };

    use super::*;

    struct MemFile {
        name: String,
        data: Rc<RefCell<Vec<u8>>>,
        writable: bool,
    }

    struct MemWriter {
        data: Rc<RefCell<Vec<u8>>>,
    }

    impl FileWriter for MemWriter {
        fn write_at<'a>(&'a mut self, offset: u64, bytes: &'a [u8]) -> FileWriteFuture<'a> {
            let mut buf = self.data.borrow_mut();
            let start = offset as usize;
            let end = start + bytes.len();
            if buf.len() < end {
                buf.resize(end, 0);
            }
            buf[start..end].copy_from_slice(bytes);
            Box::pin(async { Ok(()) })
        }

        fn set_len(&mut self, len: u64) -> FileWriteFuture<'_> {
            self.data.borrow_mut().resize(len as usize, 0);
            Box::pin(async { Ok(()) })
        }

        fn finish(self: Box<Self>) -> FileFinishFuture {
            Box::pin(async { Ok(()) })
        }
    }

    impl WaftFileHandle for MemFile {
        fn name(&self) -> &str {
            &self.name
        }

        fn url(&self) -> String {
            format!("content://mock/{}", self.name)
        }

        fn size(&self) -> FileSizeFuture {
            let len = self.data.borrow().len() as u64;
            Box::pin(async move { Ok(len) })
        }

        fn read_at<'a>(&'a self, offset: u64, buf: &'a mut [u8]) -> FileReadFuture<'a> {
            let data = self.data.borrow();
            let start = (offset as usize).min(data.len());
            let n = (data.len() - start).min(buf.len());
            buf[..n].copy_from_slice(&data[start..start + n]);
            Box::pin(async move { Ok(n) })
        }

        fn open_write(&self) -> Option<FileOpenFuture<Box<dyn FileWriter>>> {
            if !self.writable {
                return None;
            }
            let data = self.data.clone();
            Some(Box::pin(async move {
                Ok(Box::new(MemWriter { data }) as Box<dyn FileWriter>)
            }))
        }
    }

    struct MemStream {
        name: String,
        bytes: Vec<u8>,
        pos: usize,
    }

    impl WaftFileStream for MemStream {
        fn name(&self) -> &str {
            &self.name
        }

        fn url(&self) -> String {
            format!("content://stream/{}", self.name)
        }

        fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> FileReadFuture<'a> {
            let n = (self.bytes.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
            self.pos += n;
            Box::pin(async move { Ok(n) })
        }
    }

    type SharedBytes = Rc<RefCell<Vec<u8>>>;

    #[derive(Clone)]
    struct MemFolder {
        name: String,
        files: Rc<RefCell<BTreeMap<String, SharedBytes>>>,
        dirs: Rc<RefCell<BTreeMap<String, MemFolder>>>,
        writable: bool,
    }

    impl MemFolder {
        fn new(name: &str, writable: bool) -> Self {
            Self {
                name: name.to_owned(),
                files: Rc::new(RefCell::new(BTreeMap::new())),
                dirs: Rc::new(RefCell::new(BTreeMap::new())),
                writable,
            }
        }
    }

    impl WaftFolderHandle for MemFolder {
        fn name(&self) -> &str {
            &self.name
        }

        fn url(&self) -> Option<String> {
            Some(format!("content://tree/{}", self.name))
        }

        fn entries(&self) -> FolderEntriesFuture {
            let mut out = Vec::new();
            for name in self.files.borrow().keys() {
                out.push(FolderEntry {
                    name: name.clone(),
                    kind: EntryKind::File,
                });
            }
            for name in self.dirs.borrow().keys() {
                out.push(FolderEntry {
                    name: name.clone(),
                    kind: EntryKind::Folder,
                });
            }
            Box::pin(async move { Ok(out) })
        }

        fn open_file(&self, name: &str) -> FileOpenFuture<PickedFile> {
            let found = self.files.borrow().get(name).cloned();
            let is_dir = self.dirs.borrow().contains_key(name);
            let name = name.to_owned();
            let writable = self.writable;
            Box::pin(async move {
                if let Some(data) = found {
                    Ok(PickedFile::Handle(Box::new(MemFile {
                        name,
                        data,
                        writable,
                    })))
                } else if is_dir {
                    Err(io::Error::from(io::ErrorKind::IsADirectory))
                } else {
                    Err(io::Error::from(io::ErrorKind::NotFound))
                }
            })
        }

        fn open_folder(&self, name: &str) -> FileOpenFuture<PickedFolder> {
            let found = self.dirs.borrow().get(name).cloned();
            Box::pin(async move {
                match found {
                    Some(dir) => Ok(PickedFolder::Handle(Box::new(dir))),
                    None => Err(io::Error::from(io::ErrorKind::NotFound)),
                }
            })
        }

        fn create_file(&self, name: &str) -> Option<FileOpenFuture<PickedFile>> {
            if !self.writable {
                return None;
            }
            let data = self
                .files
                .borrow_mut()
                .entry(name.to_owned())
                .or_insert_with(|| Rc::new(RefCell::new(Vec::new())))
                .clone();
            let name = name.to_owned();
            Some(Box::pin(async move {
                Ok(PickedFile::Handle(Box::new(MemFile {
                    name,
                    data,
                    writable: true,
                })))
            }))
        }

        fn create_folder(&self, name: &str) -> Option<FileOpenFuture<PickedFolder>> {
            if !self.writable {
                return None;
            }
            let dir = self
                .dirs
                .borrow_mut()
                .entry(name.to_owned())
                .or_insert_with(|| MemFolder::new(name, true))
                .clone();
            Some(Box::pin(
                async move { Ok(PickedFolder::Handle(Box::new(dir))) },
            ))
        }
    }

    fn drive<F: std::future::Future>(tester: &mut WidgetTester, fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        for _ in 0..64 {
            if let std::task::Poll::Ready(val) = fut.as_mut().poll(&mut cx) {
                return val;
            }
            tester.pump();
        }
        panic!("async picked-handle operation did not complete within 64 pumps");
    }

    #[test]
    fn handle_file_supports_read_write_append_and_truncate() {
        let mut tester = WidgetTester::new();
        let backing = Rc::new(RefCell::new(b"hello".to_vec()));
        let handle = Box::new(MemFile {
            name: "note.txt".to_owned(),
            data: backing.clone(),
            writable: true,
        });
        let file = spawn_handle_file(&mut tester.shell().app(), handle);

        assert_eq!(drive(&mut tester, file.read(0, 16)).unwrap(), b"hello");
        drive(&mut tester, file.append(b" world".to_vec())).unwrap();
        assert_eq!(drive(&mut tester, file.stat()).unwrap().size, 11);
        drive(&mut tester, file.write(6, b"WaOS!".to_vec())).unwrap();
        assert_eq!(
            drive(&mut tester, file.read(0, 32)).unwrap(),
            b"hello WaOS!"
        );
        drive(&mut tester, file.set_size(5)).unwrap();
        assert_eq!(drive(&mut tester, file.read(0, 32)).unwrap(), b"hello");
    }

    #[test]
    fn stream_file_reads_into_readonly_buffer() {
        let mut tester = WidgetTester::new();
        let stream = Box::new(MemStream {
            name: "pipe.bin".to_owned(),
            bytes: b"streamed-bytes".to_vec(),
            pos: 0,
        });
        let (tx, rx) = oneshot::channel();
        tester.shell().app().spawn(async move |cx| {
            let res = picked_file_to_target(cx, PickedFile::Stream(stream), false).await;
            let _ = tx.send(res);
        });
        let target = drive(&mut tester, rx).unwrap().unwrap();
        assert_eq!(target.display_name, "pipe.bin");
        let Node::File(file) = drive(
            &mut tester,
            target.dir.open(
                "pipe.bin",
                OpenOptions {
                    read: true,
                    ..Default::default()
                },
            ),
        )
        .unwrap() else {
            panic!("expected file");
        };
        assert_eq!(drive(&mut tester, file.read(9, 16)).unwrap(), b"bytes");
        assert_eq!(
            drive(&mut tester, file.write(0, b"no".to_vec())),
            Err(FileError::ReadOnlyFileSystem)
        );
    }

    #[test]
    fn handle_directory_supports_nested_open_create_stat_and_rejects_traversal() {
        let mut tester = WidgetTester::new();
        let root = MemFolder::new("project", true);
        let src = MemFolder::new("src", true);
        src.files.borrow_mut().insert(
            "main.rs".to_owned(),
            Rc::new(RefCell::new(b"fn main(){}".to_vec())),
        );
        root.dirs.borrow_mut().insert("src".to_owned(), src);

        let dir = spawn_handle_dir(&mut tester.shell().app(), Box::new(root));

        let entries = drive(&mut tester, dir.entries()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "src");
        assert_eq!(entries[0].kind, Kind::Directory);

        let meta = drive(&mut tester, dir.stat("src/main.rs", true)).unwrap();
        assert_eq!(meta.kind, Kind::File);
        assert_eq!(meta.size, 11);

        let Node::File(file) = drive(
            &mut tester,
            dir.open(
                "src/new.txt",
                OpenOptions {
                    read: true,
                    write: true,
                    create: true,
                    exclusive: true,
                    ..Default::default()
                },
            ),
        )
        .unwrap() else {
            panic!("expected created file");
        };
        drive(&mut tester, file.write(0, b"hi!".to_vec())).unwrap();
        assert_eq!(drive(&mut tester, file.read(0, 16)).unwrap(), b"hi!");

        // Exclusive create on existing file fails with Exists.
        assert_eq!(
            drive(
                &mut tester,
                dir.open(
                    "src/new.txt",
                    OpenOptions {
                        write: true,
                        create: true,
                        exclusive: true,
                        ..Default::default()
                    },
                ),
            )
            .err(),
            Some(FileError::Exists)
        );

        // Creating a subdirectory and rejecting path traversal.
        drive(&mut tester, dir.create_directory("src/nested")).unwrap();
        assert_eq!(
            drive(&mut tester, dir.stat("src/nested", true))
                .unwrap()
                .kind,
            Kind::Directory
        );
        assert_eq!(
            drive(&mut tester, dir.stat("../escape", true)),
            Err(FileError::AccessDenied)
        );
    }
}
