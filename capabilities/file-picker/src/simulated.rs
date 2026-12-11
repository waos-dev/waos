//! Deterministic scriptable `FilePicker` for headless unit and E2E tests.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use waos_cap_files::ExternalTarget;
use waos_cap_views::ViewId;

use crate::{FilePicker, FolderOptions, OpenOptions, PickerError, SaveOptions};

enum Scripted {
    File(Option<PathBuf>),
    Files(Vec<PathBuf>),
    Folder(Option<PathBuf>),
    Save(Option<PathBuf>),
}

/// Scriptable `FilePicker` that opens host test paths as [`ExternalTarget`]s without touching
/// any `Namespace`.
pub struct SimulatedFilePicker {
    queue: Mutex<VecDeque<Scripted>>,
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
}

#[async_trait]
impl FilePicker for SimulatedFilePicker {
    async fn open_file(
        &self,
        _parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::File(Some(path))) => ExternalTarget::host_file(path, options.writable)
                .map(Some)
                .map_err(|e| PickerError::Failed(e.to_string())),
            Some(Scripted::File(None)) | None => Ok(None),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }

    async fn open_files(
        &self,
        _parent: Option<ViewId>,
        options: OpenOptions,
    ) -> Result<Vec<ExternalTarget>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::Files(paths)) => paths
                .into_iter()
                .map(|p| {
                    ExternalTarget::host_file(p, options.writable)
                        .map_err(|e| PickerError::Failed(e.to_string()))
                })
                .collect(),
            None => Ok(Vec::new()),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }

    async fn open_folder(
        &self,
        _parent: Option<ViewId>,
        options: FolderOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::Folder(Some(path))) => ExternalTarget::host_dir(path, options.writable)
                .map(Some)
                .map_err(|e| PickerError::Failed(e.to_string())),
            Some(Scripted::Folder(None)) | None => Ok(None),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }

    async fn save_file(
        &self,
        _parent: Option<ViewId>,
        _options: SaveOptions,
    ) -> Result<Option<ExternalTarget>, PickerError> {
        let next = self
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        match next {
            Some(Scripted::Save(Some(path))) => ExternalTarget::host_file(path, true)
                .map(Some)
                .map_err(|e| PickerError::Failed(e.to_string())),
            Some(Scripted::Save(None)) | None => Ok(None),
            _ => Err(PickerError::Failed(
                "unexpected scripted picker entry".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use waos_cap_files::DirRights;
    use waos_kernel::RevokeGate;

    use super::*;
    use crate::FilePickerHandle;

    #[tokio::test]
    async fn picker_returns_external_targets_and_enforces_revocation() {
        let tmp = std::env::temp_dir().join(format!("waos-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let music = tmp.join("Music");
        std::fs::create_dir_all(&music).unwrap();
        let song = music.join("track.flac");
        std::fs::write(&song, b"audio").unwrap();

        let sim = Arc::new(SimulatedFilePicker::new());
        sim.push_open_file(Some(song));
        sim.push_open_folder(Some(music));
        sim.push_save_file(Some(tmp.join("export.m3u")));
        sim.push_open_file(None);

        let gate = RevokeGate::new();
        let handle = FilePickerHandle::new(sim, gate.token());

        let picked_file = handle
            .open_file(None, OpenOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(picked_file.display_name, "track.flac");
        assert!(!picked_file.is_directory());
        assert_eq!(picked_file.rights, DirRights::READ_ONLY);

        let picked_dir = handle
            .open_folder(None, FolderOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(picked_dir.display_name, "Music");
        assert!(picked_dir.is_directory());

        let saved = handle
            .save_file(None, SaveOptions::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.display_name, "export.m3u");
        assert_eq!(saved.rights, DirRights::READ_WRITE);

        assert!(
            handle
                .open_file(None, OpenOptions::default())
                .await
                .unwrap()
                .is_none()
        );

        gate.revoke();
        assert!(matches!(
            handle.open_file(None, OpenOptions::default()).await,
            Err(PickerError::Denied)
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
