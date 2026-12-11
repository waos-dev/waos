//! Capability-scoped directory watching (`FileChange`, `DirWatch`, and `notify` host watcher).
//!
//! All reported paths are confined relative to the watched directory root (POSIX `/` separators,
//! `"."` for the root itself) so host paths never leak across capability boundaries. Dropping
//! [`DirWatch`] or revoking its parent [`DirHandle`](crate::DirHandle) stops the underlying OS
//! watcher immediately.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::Stream;
use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use waos_kernel::RevokeToken;

use crate::FileError;

/// One filesystem change relative to a watched directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    Created(String),
    Modified(String),
    Removed(String),
    Renamed(String, String),
    Moved(String),
    Other(String),
    Rescan(Option<String>),
}

/// Live stream of batched [`FileChange`] events for a watched directory.
///
/// Dropping `DirWatch` releases its underlying OS watcher / task immediately.
pub struct DirWatch {
    rx: mpsc::UnboundedReceiver<Vec<FileChange>>,
    _guard: Box<dyn Any + Send + Sync>,
}

impl DirWatch {
    pub fn from_parts(
        rx: mpsc::UnboundedReceiver<Vec<FileChange>>,
        guard: impl Any + Send + Sync + 'static,
    ) -> Self {
        Self {
            rx,
            _guard: Box::new(guard),
        }
    }

    pub async fn recv(&mut self) -> Option<Vec<FileChange>> {
        self.rx.recv().await
    }

    /// Wraps this watch so revoking `revoke` immediately closes the stream and drops the inner
    /// OS watcher.
    pub fn with_revoke(mut self, revoke: RevokeToken) -> Self {
        if revoke.is_revoked() {
            let (_tx, rx) = mpsc::unbounded_channel();
            return Self::from_parts(rx, ());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = revoke.wait_revoked() => break,
                    () = tx.closed() => break,
                    batch = self.recv() => {
                        let Some(batch) = batch else {
                            break;
                        };
                        if tx.send(batch).is_err() {
                            break;
                        }
                    }
                }
            }
            drop(self);
        });
        Self::from_parts(rx, AbortOnDrop(handle))
    }
}

impl Stream for DirWatch {
    type Item = Vec<FileChange>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Starts a real OS directory watcher on `root`, batching events over `latency`.
pub(crate) fn watch_host_dir(
    root: PathBuf,
    recursive: bool,
    latency: Duration,
) -> Result<DirWatch, FileError> {
    let canonical_root = std::fs::canonicalize(&root).unwrap_or(root);
    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<notify::Result<Event>>();

    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = raw_tx.send(res);
    })
    .map_err(|err| FileError::Io(format!("failed to create file watcher: {err}")))?;

    let mode = if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    watcher
        .watch(&canonical_root, mode)
        .map_err(|err| FileError::Io(format!("failed to watch directory: {err}")))?;

    let (batch_tx, batch_rx) = mpsc::unbounded_channel();
    let batch_task = tokio::spawn(async move {
        // Keep `watcher` alive inside this task; dropping `DirWatch` aborts the task and drops it.
        let _watcher = watcher;
        let mut pending: Vec<FileChange> = Vec::new();
        let mut flushing = false;
        let deadline = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(deadline);

        loop {
            tokio::select! {
                () = batch_tx.closed() => break,
                () = &mut deadline, if flushing => {
                    flushing = false;
                    if !pending.is_empty() && batch_tx.send(std::mem::take(&mut pending)).is_err() {
                        break;
                    }
                }
                maybe = raw_rx.recv() => {
                    let Some(event) = maybe else {
                        break;
                    };
                    let mut converted = convert_event(&canonical_root, event);
                    if converted.is_empty() {
                        continue;
                    }
                    if latency.is_zero() {
                        if batch_tx.send(converted).is_err() {
                            break;
                        }
                    } else {
                        pending.append(&mut converted);
                        if !flushing {
                            deadline.as_mut().reset(tokio::time::Instant::now() + latency);
                            flushing = true;
                        }
                    }
                }
            }
        }
    });

    Ok(DirWatch::from_parts(batch_rx, AbortOnDrop(batch_task)))
}

fn convert_event(root: &Path, event: notify::Result<Event>) -> Vec<FileChange> {
    let Ok(event) = event else {
        return vec![FileChange::Rescan(None)];
    };

    if event.need_rescan() {
        let path = event.paths.first().and_then(|p| relative_path(root, p));
        return vec![FileChange::Rescan(path)];
    }

    if matches!(event.kind, EventKind::Access(_)) {
        return Vec::new();
    }

    if matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both))
    ) && event.paths.len() >= 2
    {
        let from = relative_path(root, &event.paths[0]);
        let to = relative_path(root, &event.paths[1]);
        return match (from, to) {
            (Some(a), Some(b)) => vec![FileChange::Renamed(a, b)],
            (Some(p), None) | (None, Some(p)) => vec![FileChange::Moved(p)],
            (None, None) => Vec::new(),
        };
    }

    event
        .paths
        .iter()
        .filter_map(|p| relative_path(root, p))
        .map(|rel| match event.kind {
            EventKind::Create(_) => FileChange::Created(rel),
            EventKind::Modify(ModifyKind::Name(_)) => FileChange::Moved(rel),
            EventKind::Modify(_) => FileChange::Modified(rel),
            EventKind::Remove(_) => FileChange::Removed(rel),
            _ => FileChange::Other(rel),
        })
        .collect()
}

fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    if rel.as_os_str().is_empty() {
        return Some(".".to_owned());
    }
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    if parts.is_empty() {
        Some(".".to_owned())
    } else {
        Some(parts.join("/"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use waos_kernel::RevokeGate;

    use super::*;
    use crate::{DirHandle, DirRights, HostDirectory};

    #[tokio::test]
    async fn host_directory_watch_reports_relative_changes_and_stops_on_revoke() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Arc::new(HostDirectory::open(tmp.path()).unwrap());
        let gate = RevokeGate::new();
        let handle = DirHandle::new(dir, DirRights::READ_WRITE, gate.token());

        let mut watch = handle.watch(true, Duration::from_millis(20)).await.unwrap();

        // Give OS watcher a tiny moment to settle, then create a file inside a subdirectory.
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub/hello.txt"), b"hi").unwrap();

        let mut saw_relative = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(batch)) =
                tokio::time::timeout(Duration::from_millis(500), watch.recv()).await
            {
                for change in batch {
                    let path = match &change {
                        FileChange::Created(p)
                        | FileChange::Modified(p)
                        | FileChange::Removed(p)
                        | FileChange::Moved(p)
                        | FileChange::Other(p) => Some(p.as_str()),
                        FileChange::Renamed(_, to) => Some(to.as_str()),
                        FileChange::Rescan(p) => p.as_deref(),
                    };
                    if let Some(p) = path {
                        assert!(!p.starts_with('/'), "leaked host absolute path: {p}");
                        if p == "sub/hello.txt" || p == "sub" {
                            saw_relative = true;
                        }
                    }
                }
                if saw_relative {
                    break;
                }
            }
        }
        assert!(saw_relative, "expected relative change for sub/hello.txt");

        // Live-revoking the DirHandle terminates the watch stream immediately.
        gate.revoke();
        let next = tokio::time::timeout(Duration::from_secs(2), watch.recv())
            .await
            .expect("revoked watch should close promptly");
        assert!(next.is_none());
    }
}
