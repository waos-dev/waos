//! Virtual single-file directory exposing exactly one file under its display name.
//!
//! Used by `file-picker` and `data-transfer` to mount a user-selected single file into a process
//! namespace (e.g. `/mounts/1/song.flac`) without exposing any sibling files in its host parent
//! directory.

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use cap_std::ambient_authority;
use cap_std::fs::Dir;

use crate::host::{on_blocking_thread, open_in_dir, stat_in_dir};
use crate::host_file::HostFile;
use crate::{Directory, Entry, File, FileError, Kind, Metadata, Node, OpenOptions};

enum Backing {
    /// Confined to a single filename inside an opened `cap_std::fs::Dir`.
    Host {
        parent: Arc<Dir>,
        host_name: String,
        host_path: PathBuf,
    },
    /// Direct host file path used on sandboxed platforms (e.g. iOS `UIDocumentPicker`, macOS App
    /// Sandbox) where the OS grants access to the picked file itself but denies opening its parent
    /// directory. `SingleFileDir` only ever accepts operations on its exact single `name`.
    DirectPath(PathBuf),
    /// Backed directly by an already-open `File` trait object (in-memory, Android SAF, Web).
    Handle(Arc<dyn File>),
}

/// Virtual `Directory` containing at most one file (`name`), leaking zero siblings.
pub struct SingleFileDir {
    name: String,
    backing: Backing,
}

impl SingleFileDir {
    /// Exposes a single host file path (`host_path`) under its filename (or `display_name`).
    /// The file does not need to exist yet (supports `save-file` targets with `create: true`).
    pub fn open_host_file(
        host_path: impl AsRef<Path>,
        display_name: Option<String>,
    ) -> io::Result<Self> {
        let path: PathBuf = host_path.as_ref().to_path_buf();
        let host_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
            .to_owned();
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let host_path = std::fs::canonicalize(&path).unwrap_or(path);
        let name = display_name.unwrap_or_else(|| host_name.clone());
        match Dir::open_ambient_dir(&parent_path, ambient_authority()) {
            Ok(parent) => Ok(Self {
                name,
                backing: Backing::Host {
                    parent: Arc::new(parent),
                    host_name,
                    host_path,
                },
            }),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                // Verify the file itself is reachable before accepting the direct-path fallback.
                if let Err(meta_err) = std::fs::metadata(&host_path) {
                    let _ = std::fs::File::open(&host_path).map_err(|_| meta_err)?;
                }
                Ok(Self {
                    name,
                    backing: Backing::DirectPath(host_path),
                })
            }
            Err(err) => Err(err),
        }
    }

    /// Exposes a single host file via direct path without opening its parent directory.
    #[cfg(test)]
    fn from_direct_path(
        host_path: impl AsRef<Path>,
        display_name: Option<String>,
    ) -> io::Result<Self> {
        let path = host_path.as_ref().to_path_buf();
        let host_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
            .to_owned();
        let host_path = std::fs::canonicalize(&path).unwrap_or(path);
        let name = display_name.unwrap_or(host_name);
        Ok(Self {
            name,
            backing: Backing::DirectPath(host_path),
        })
    }

    /// Exposes an arbitrary `File` implementation under `name`.
    pub fn from_file(name: impl Into<String>, file: Arc<dyn File>) -> Self {
        Self {
            name: name.into(),
            backing: Backing::Handle(file),
        }
    }

    pub fn file_name(&self) -> &str {
        &self.name
    }

    pub(crate) fn resolve_host_path(&self, rel: &str) -> Result<Option<PathBuf>, FileError> {
        let host_path = match &self.backing {
            Backing::Host { host_path, .. } | Backing::DirectPath(host_path) => host_path,
            Backing::Handle(_) => return Ok(None),
        };
        let clean = rel.trim_start_matches("./").trim_end_matches('/');
        if clean.is_empty() || clean == "." || self.matches(clean) {
            Ok(Some(host_path.clone()))
        } else {
            Err(FileError::NotFound)
        }
    }

    fn matches(&self, path: &str) -> bool {
        let trimmed = path.trim_start_matches("./").trim_end_matches('/');
        trimmed == self.name
    }
}

fn open_direct_file(path: &Path, options: OpenOptions) -> io::Result<cap_std::fs::File> {
    if options.create && options.directory {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let writes = options.write || options.create || options.truncate;
    let mut std_opts = std::fs::OpenOptions::new();
    std_opts
        .read(options.read || !writes)
        .write(writes)
        .truncate(options.truncate)
        .create(options.create && !options.exclusive)
        .create_new(options.create && options.exclusive);
    let file = std_opts.open(path)?;
    if file.metadata()?.is_dir() {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    Ok(cap_std::fs::File::from_std(file))
}

fn stat_direct_file(path: &Path, follow_links: bool) -> io::Result<Metadata> {
    let meta = if follow_links {
        std::fs::metadata(path)?
    } else {
        std::fs::symlink_metadata(path)?
    };
    let ft = meta.file_type();
    let kind = if ft.is_dir() {
        Kind::Directory
    } else if ft.is_file() {
        Kind::File
    } else if ft.is_symlink() {
        Kind::Link
    } else {
        Kind::Other
    };
    #[cfg(unix)]
    let (links, identity) = {
        use std::os::unix::fs::MetadataExt as _;
        (meta.nlink(), (meta.dev(), meta.ino()))
    };
    #[cfg(not(unix))]
    let (links, identity) = (1, (0, 0));
    Ok(Metadata {
        kind,
        size: meta.len(),
        links,
        accessed: meta.accessed().ok(),
        modified: meta.modified().ok(),
        identity,
    })
}

fn virtual_dir_metadata() -> Metadata {
    Metadata {
        kind: Kind::Directory,
        size: 0,
        links: 1,
        accessed: None,
        modified: None,
        identity: (0x7761_6f73_7366, 1), // "waossf"
    }
}

#[async_trait]
impl Directory for SingleFileDir {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let clean = path.trim_start_matches("./").trim_end_matches('/');
        if clean.is_empty() || clean == "." {
            if options.write || options.create || options.truncate {
                return Err(FileError::IsDirectory);
            }
            return Ok(Node::Directory(Arc::new(Self {
                name: self.name.clone(),
                backing: match &self.backing {
                    Backing::Host {
                        parent,
                        host_name,
                        host_path,
                    } => Backing::Host {
                        parent: parent.clone(),
                        host_name: host_name.clone(),
                        host_path: host_path.clone(),
                    },
                    Backing::DirectPath(host_path) => Backing::DirectPath(host_path.clone()),
                    Backing::Handle(file) => Backing::Handle(file.clone()),
                },
            })));
        }
        if !self.matches(clean) {
            return Err(if options.create {
                FileError::AccessDenied
            } else {
                FileError::NotFound
            });
        }
        if options.directory {
            return Err(FileError::NotDirectory);
        }

        match &self.backing {
            Backing::Host {
                parent, host_name, ..
            } => {
                let parent = parent.clone();
                let host_name = host_name.clone();
                let file =
                    on_blocking_thread(move || match open_in_dir(&parent, &host_name, options)? {
                        crate::host::Opened::File(f) => Ok(f),
                        crate::host::Opened::Directory(_) => {
                            Err(io::ErrorKind::IsADirectory.into())
                        }
                    })
                    .await?;
                Ok(Node::File(Arc::new(HostFile::new(file))))
            }
            Backing::DirectPath(host_path) => {
                let host_path = host_path.clone();
                let file =
                    on_blocking_thread(move || open_direct_file(&host_path, options)).await?;
                Ok(Node::File(Arc::new(HostFile::new(file))))
            }
            Backing::Handle(file) => {
                if options.create && options.exclusive {
                    return Err(FileError::Exists);
                }
                if options.truncate {
                    file.set_size(0).await?;
                }
                Ok(Node::File(file.clone()))
            }
        }
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        match &self.backing {
            Backing::Host {
                parent, host_name, ..
            } => {
                let parent = parent.clone();
                let host_name = host_name.clone();
                let name = self.name.clone();
                on_blocking_thread(move || match parent.metadata(&host_name) {
                    Ok(meta) if meta.is_file() => Ok(vec![Entry {
                        name,
                        kind: Kind::File,
                    }]),
                    Ok(_) | Err(_) => Ok(Vec::new()),
                })
                .await
            }
            Backing::DirectPath(host_path) => {
                let host_path = host_path.clone();
                let name = self.name.clone();
                on_blocking_thread(move || match std::fs::metadata(&host_path) {
                    Ok(meta) if meta.is_file() => Ok(vec![Entry {
                        name,
                        kind: Kind::File,
                    }]),
                    Ok(_) | Err(_) => Ok(Vec::new()),
                })
                .await
            }
            Backing::Handle(file) => {
                let kind = file.stat().await.map(|m| m.kind).unwrap_or(Kind::File);
                Ok(vec![Entry {
                    name: self.name.clone(),
                    kind,
                }])
            }
        }
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        let clean = path.trim_start_matches("./").trim_end_matches('/');
        if clean.is_empty() || clean == "." {
            return Ok(virtual_dir_metadata());
        }
        if !self.matches(clean) {
            return Err(FileError::NotFound);
        }
        match &self.backing {
            Backing::Host {
                parent, host_name, ..
            } => {
                let parent = parent.clone();
                let host_name = host_name.clone();
                on_blocking_thread(move || stat_in_dir(&parent, &host_name, follow_links)).await
            }
            Backing::DirectPath(host_path) => {
                let host_path = host_path.clone();
                on_blocking_thread(move || stat_direct_file(&host_path, follow_links)).await
            }
            Backing::Handle(file) => file.stat().await,
        }
    }

    async fn create_directory(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::AccessDenied)
    }

    async fn remove_directory(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::AccessDenied)
    }

    async fn remove_file(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::AccessDenied)
    }

    async fn rename_to(
        &self,
        _from: &str,
        _to_dir: &dyn Directory,
        _to: &str,
    ) -> Result<(), FileError> {
        Err(FileError::AccessDenied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn single_file_dir_exposes_only_target_and_hides_siblings() {
        let tmp = std::env::temp_dir().join(format!("waos-sfd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let target = tmp.join("chosen.txt");
        let sibling = tmp.join("secret.txt");
        std::fs::write(&target, b"hello single").unwrap();
        std::fs::write(&sibling, b"do not leak").unwrap();

        let dir = SingleFileDir::open_host_file(&target, None).unwrap();
        let entries = dir.entries().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "chosen.txt");

        let Node::File(file) = dir
            .open(
                "chosen.txt",
                OpenOptions {
                    read: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected file");
        };
        assert_eq!(file.read(0, 64).await.unwrap(), b"hello single");

        assert_eq!(
            dir.open(
                "secret.txt",
                OpenOptions {
                    read: true,
                    ..Default::default()
                },
            )
            .await
            .err(),
            Some(FileError::NotFound)
        );
        assert_eq!(dir.stat("secret.txt", true).await, Err(FileError::NotFound));

        // Save-file style target that does not exist yet can be created under its exact name,
        // while any other name is denied.
        let save_target = tmp.join("new-export.txt");
        let save_dir = SingleFileDir::open_host_file(&save_target, None).unwrap();
        assert!(save_dir.entries().await.unwrap().is_empty());
        assert_eq!(
            save_dir
                .open(
                    "other.txt",
                    OpenOptions {
                        write: true,
                        create: true,
                        ..Default::default()
                    },
                )
                .await
                .err(),
            Some(FileError::AccessDenied)
        );
        let Node::File(created) = save_dir
            .open(
                "new-export.txt",
                OpenOptions {
                    write: true,
                    create: true,
                    truncate: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected file");
        };
        created.write(0, b"saved!".to_vec()).await.unwrap();
        assert_eq!(std::fs::read(&save_target).unwrap(), b"saved!");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn direct_path_backing_serves_single_file_without_opening_parent() {
        let tmp = std::env::temp_dir().join(format!("waos-sfd-direct-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let target = tmp.join("movie.swf");
        std::fs::write(&target, b"FWS-direct").unwrap();

        let dir = SingleFileDir::from_direct_path(&target, None).unwrap();
        assert_eq!(dir.file_name(), "movie.swf");
        let entries = dir.entries().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "movie.swf");

        let meta = dir.stat("movie.swf", true).await.unwrap();
        assert_eq!(meta.kind, Kind::File);
        assert_eq!(meta.size, 10);

        let Node::File(file) = dir
            .open(
                "movie.swf",
                OpenOptions {
                    read: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected file");
        };
        assert_eq!(file.read(0, 64).await.unwrap(), b"FWS-direct");
        assert_eq!(
            dir.stat("sibling.swf", true).await,
            Err(FileError::NotFound)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
