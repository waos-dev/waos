//! Deterministic in-memory `FilePicker` for headless unit and E2E tests.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_cap_files::{DirHandle, DirRights, FsHandle, HostDirectory, SingleFileDir};
use waos_cap_views::ViewId;
use waos_kernel::{Namespace, RevokeToken};

use crate::{FilePicker, FolderOptions, OpenOptions, PickedEntry, PickerError, SaveOptions};

enum Scripted {
    File(Option<PathBuf>),
    Files(Vec<PathBuf>),
    Folder(Option<PathBuf>),
    Save(Option<PathBuf>),
}

/// Scriptable `FilePicker` that mounts host test paths into the caller's `Namespace`.
pub struct SimulatedFilePicker {
    queue: Mutex<VecDeque<Scripted>>,
    next_id: AtomicU64,
}

impl Default for SimulatedFilePicker {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedFilePicker {
    pub fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn push_open_file(&self, path: Option<PathBuf>) {
        self.queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Scripted::File(path));
    }

    pub fn push_open_files(&self, paths: Vec<PathBuf>) {
        self.queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Scripted::Files(paths));
    }

    pub fn push_open_folder(&self, path: Option<PathBuf>) {
        self.queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Scripted::Folder(path));
    }

    pub fn push_save_file(&self, path: Option<PathBuf>) {
        self.queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Scripted::Save(path));
    }

    fn mount_file(
        &self,
        ns: &Namespace,
        host_path: PathBuf,
        writable: bool,
    ) -> Result<PickedEntry, PickerError> {
        let dir = SingleFileDir::open_host_file(&host_path, None)
            .map_err(|e| PickerError::Failed(e.to_string()))?;
        let display_name = dir.file_name().to_owned();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mount_dir = format!("/mounts/{id}");
        let rights = if writable {
            DirRights::READ_WRITE
        } else {
            DirRights::READ_ONLY
        };
        let handle = DirHandle::new(Arc::new(dir), rights, RevokeToken::never());
        ns.bind(&mount_dir, Arc::new(FsHandle::Dir(handle)))
            .map_err(|e| PickerError::Failed(e.to_string()))?;
        Ok(PickedEntry {
            path: format!("{mount_dir}/{display_name}"),
            display_name,
            is_directory: false,
        })
    }

    fn mount_folder(
        &self,
        ns: &Namespace,
        host_path: PathBuf,
        writable: bool,
    ) -> Result<PickedEntry, PickerError> {
        let dir =
            HostDirectory::open(&host_path).map_err(|e| PickerError::Failed(e.to_string()))?;
        let display_name = host_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("folder")
            .to_owned();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mount_path = format!("/mounts/{id}/{display_name}");
        let rights = if writable {
            DirRights::READ_WRITE
        } else {
            DirRights::READ_ONLY
        };
        let handle = DirHandle::new(Arc::new(dir), rights, RevokeToken::never());
        ns.bind(&mount_path, Arc::new(FsHandle::Dir(handle)))
            .map_err(|e| PickerError::Failed(e.to_string()))?;
        Ok(PickedEntry {
            path: mount_path,
            display_name,
            is_directory: true,
        })
    }
}

#[async_trait]
impl FilePicker for SimulatedFilePicker {
    async fn open_file(
        &self,
        ns: &Namespace,
        _parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Option<PickedEntry>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::File(Some(path))) => {
                Ok(Some(self.mount_file(ns, path, options.writable)?))
            }
            Some(Scripted::File(None)) | None => Ok(None),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }

    async fn open_files(
        &self,
        ns: &Namespace,
        _parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<PickedEntry>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::Files(paths)) => paths
                .into_iter()
                .map(|p| self.mount_file(ns, p, options.writable))
                .collect(),
            None => Ok(Vec::new()),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }

    async fn open_folder(
        &self,
        ns: &Namespace,
        _parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<PickedEntry>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::Folder(Some(path))) => {
                Ok(Some(self.mount_folder(ns, path, options.writable)?))
            }
            Some(Scripted::Folder(None)) | None => Ok(None),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }

    async fn save_file(
        &self,
        ns: &Namespace,
        _parent: Option<ViewId>,
        _options: SaveOptions,
    ) -> Result<Option<PickedEntry>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::Save(Some(path))) => Ok(Some(self.mount_file(ns, path, true)?)),
            Some(Scripted::Save(None)) | None => Ok(None),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use waos_kernel::{Kernel, ProcessEnv, RevokeGate};

    use super::*;
    use crate::FilePickerHandle;

    #[tokio::test]
    async fn picker_mounts_files_folders_save_targets_and_enforces_revocation() {
        let tmp = std::env::temp_dir().join(format!("waos-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let music = tmp.join("Music");
        std::fs::create_dir_all(&music).unwrap();
        let song = music.join("track.flac");
        std::fs::write(&song, b"audio").unwrap();

        let sim = Arc::new(SimulatedFilePicker::new());
        sim.push_open_file(Some(song.clone()));
        sim.push_open_folder(Some(music.clone()));
        sim.push_save_file(Some(tmp.join("export.m3u")));
        sim.push_open_file(None);

        let gate = RevokeGate::new();
        let handle = FilePickerHandle::new(sim, gate.token());
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let proc = kernel
            .root_job()
            .create_process("picker-test", ProcessEnv::new())
            .unwrap();
        let ns = proc.namespace();

        let picked_file = handle
            .open_file(ns, None, OpenOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(picked_file.display_name, "track.flac");
        assert!(!picked_file.is_directory);
        assert!(ns.get::<FsHandle>("/mounts/1").is_some());

        let picked_dir = handle
            .open_folder(ns, None, FolderOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(picked_dir.display_name, "Music");
        assert!(picked_dir.is_directory);
        assert!(ns.get::<FsHandle>(&picked_dir.path).is_some());

        let saved = handle
            .save_file(ns, None, SaveOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.display_name, "export.m3u");
        assert!(!saved.is_directory);

        // Cancelled pick returns Ok(None).
        assert_eq!(
            handle
                .open_file(ns, None, OpenOptions::default())
                .await
                .unwrap(),
            None
        );

        // Revoked handle returns Denied.
        gate.revoke();
        assert_eq!(
            handle.open_file(ns, None, OpenOptions::default()).await,
            Err(PickerError::Denied)
        );

        let _ = proc.kill();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
