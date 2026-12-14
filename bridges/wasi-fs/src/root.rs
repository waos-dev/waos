//! Live virtual `"/"` root directory backed by `ProcessHandle::namespace()`.
//!
//! Exposing a single `"/"` preopen lets `wasi-libc` / Rust `std` programs see directories
//! dynamically bound into `ProcessHandle::namespace()` after `_start` (such as `/bin` granted via
//! `"packages.read"` or user-selected directories) without private libc hooks.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use waos_cap_files::{
    DirHandle, DirRights, DirWatch, Directory, Entry, File, FileError, FileHandle, FsHandle, Kind,
    Metadata, Node, OpenOptions,
};
use waos_kernel::{ProcessHandle, RevokeGate};

const ROOT_DEV_ID: u64 = 0x7761_6f73_726f_6f74; // "waosroot"

/// Builds the single live `"/"` root `FsHandle` for `process`.
pub(crate) fn namespace_root_cap(process: ProcessHandle) -> Arc<FsHandle> {
    let gate = RevokeGate::new();
    let dir = DirHandle::new(
        Arc::new(NamespaceRootDir {
            process,
            prefix: String::new(),
        }),
        DirRights::READ_WRITE,
        gate.token(),
    );
    Arc::new(FsHandle::Dir(dir))
}

#[derive(Clone)]
struct NamespaceRootDir {
    process: ProcessHandle,
    /// Normalized relative path from `"/"` (`""` for root, `"mounts"` for `"/mounts"`).
    prefix: String,
}

impl NamespaceRootDir {
    fn full_clean(&self, rel: &str) -> String {
        if self.prefix.is_empty() {
            normalize_root_path(rel)
        } else {
            normalize_root_path(&format!("{}/{rel}", self.prefix))
        }
    }

    fn resolve_mount(&self, clean: &str) -> Result<(String, DirHandle, String), FileError> {
        let abs = format!("/{clean}");
        let mut best: Option<(String, DirHandle, String)> = None;

        for (mount_path, node) in self.process.namespace().entries_under::<FsHandle>("/") {
            if mount_path == "/svc" || mount_path.starts_with("/svc/") {
                continue;
            }
            let FsHandle::Dir(dir) = node.as_ref() else {
                continue;
            };
            let mount_norm = mount_path.trim_end_matches('/');
            let remainder = if abs == mount_norm {
                ""
            } else if let Some(rest) = abs.strip_prefix(mount_norm)
                && let Some(sub) = rest.strip_prefix('/')
            {
                sub
            } else {
                continue;
            };

            if best
                .as_ref()
                .is_none_or(|(p, _, _)| mount_norm.len() > p.len())
            {
                best = Some((mount_norm.to_owned(), dir.clone(), remainder.to_owned()));
            }
        }

        best.ok_or(FileError::NotFound)
    }

    fn child_entries(&self, clean_prefix: &str) -> Vec<Entry> {
        let mut names = BTreeSet::new();
        for (mount_path, node) in self.process.namespace().entries_under::<FsHandle>("/") {
            if mount_path == "/svc" || mount_path.starts_with("/svc/") {
                continue;
            }
            if !matches!(node.as_ref(), FsHandle::Dir(_)) {
                continue;
            }
            let trimmed = mount_path.trim_matches('/');
            let rest = if clean_prefix.is_empty() {
                Some(trimmed)
            } else {
                trimmed
                    .strip_prefix(clean_prefix)
                    .and_then(|s| s.strip_prefix('/'))
            };
            if let Some(rest) = rest
                && let Some(first) = rest.split('/').next()
                && !first.is_empty()
            {
                names.insert(first.to_owned());
            }
        }
        names
            .into_iter()
            .map(|name| Entry {
                name,
                kind: Kind::Directory,
            })
            .collect()
    }

    fn has_virtual_children(&self, clean: &str) -> bool {
        !self.child_entries(clean).is_empty()
    }
}

#[async_trait]
impl Directory for NamespaceRootDir {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let clean = self.full_clean(path);
        if clean.is_empty() {
            return Ok(Node::Directory(Arc::new(NamespaceRootDir {
                process: self.process.clone(),
                prefix: String::new(),
            })));
        }
        if let Ok((_, dir, rest)) = self.resolve_mount(&clean) {
            if rest.is_empty() {
                dir.check_read()?;
                return Ok(Node::Directory(Arc::new(CapDir(dir))));
            }
            let requested = dir.rights();
            let node = dir.open(&rest, options, requested).await?;
            return Ok(cap_node_to_node(node));
        }
        if self.has_virtual_children(&clean) {
            if options.write || options.create || options.truncate {
                return Err(FileError::IsDirectory);
            }
            return Ok(Node::Directory(Arc::new(NamespaceRootDir {
                process: self.process.clone(),
                prefix: clean,
            })));
        }
        Err(FileError::NotFound)
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        Ok(self.child_entries(&self.prefix))
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        let clean = self.full_clean(path);
        if clean.is_empty() {
            return Ok(virtual_dir_metadata(""));
        }
        if let Ok((_, dir, rest)) = self.resolve_mount(&clean) {
            return if rest.is_empty() {
                dir.stat(".", follow_links).await
            } else {
                dir.stat(&rest, follow_links).await
            };
        }
        if self.has_virtual_children(&clean) {
            return Ok(virtual_dir_metadata(&clean));
        }
        Err(FileError::NotFound)
    }

    async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        let clean = self.full_clean(path);
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            return Err(FileError::Exists);
        }
        dir.create_directory(&rest).await
    }

    async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        let clean = self.full_clean(path);
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        dir.remove_directory(&rest).await
    }

    async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        let clean = self.full_clean(path);
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            return Err(FileError::IsDirectory);
        }
        dir.remove_file(&rest).await
    }

    async fn rename_to(
        &self,
        from: &str,
        to_dir: &dyn Directory,
        to: &str,
    ) -> Result<(), FileError> {
        let from_clean = self.full_clean(from);
        let (from_mount, from_dir, from_rest) = self.resolve_mount(&from_clean)?;
        if from_rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        if let Some(other_root) = to_dir.as_any().downcast_ref::<NamespaceRootDir>() {
            let to_clean = other_root.full_clean(to);
            let (to_mount, dst_dir, to_rest) = other_root.resolve_mount(&to_clean)?;
            if to_rest.is_empty() {
                return Err(FileError::ReadOnlyFileSystem);
            }
            if from_mount != to_mount {
                return Err(FileError::CrossDevice);
            }
            return from_dir.rename_to(&from_rest, &dst_dir, &to_rest).await;
        }
        if let Some(other_cap) = to_dir.as_any().downcast_ref::<CapDir>() {
            return from_dir.rename_to(&from_rest, &other_cap.0, to).await;
        }
        Err(FileError::CrossDevice)
    }

    async fn read_link(&self, path: &str) -> Result<String, FileError> {
        let clean = self.full_clean(path);
        if clean.is_empty() {
            return Err(FileError::Invalid);
        }
        if let Ok((_, dir, rest)) = self.resolve_mount(&clean) {
            if rest.is_empty() {
                dir.check_read()?;
                return Err(FileError::Invalid);
            }
            return dir.read_link(&rest).await;
        }
        if self.has_virtual_children(&clean) {
            return Err(FileError::Invalid);
        }
        Err(FileError::NotFound)
    }
}

/// Adapts a `DirHandle` back into `Directory` so opening through `"/"` preserves the mount's
/// exact `DirRights` and live `RevokeToken`.
struct CapDir(DirHandle);

#[async_trait]
impl Directory for CapDir {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let requested = self.0.rights();
        Ok(cap_node_to_node(
            self.0.open(path, options, requested).await?,
        ))
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        self.0.entries().await
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        self.0.stat(path, follow_links).await
    }

    async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        self.0.create_directory(path).await
    }

    async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        self.0.remove_directory(path).await
    }

    async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        self.0.remove_file(path).await
    }

    async fn rename_to(
        &self,
        from: &str,
        to_dir: &dyn Directory,
        to: &str,
    ) -> Result<(), FileError> {
        if let Some(other) = to_dir.as_any().downcast_ref::<CapDir>() {
            return self.0.rename_to(from, &other.0, to).await;
        }
        Err(FileError::CrossDevice)
    }

    async fn read_link(&self, path: &str) -> Result<String, FileError> {
        self.0.read_link(path).await
    }

    async fn watch(&self, recursive: bool, latency: Duration) -> Result<DirWatch, FileError> {
        self.0.watch(recursive, latency).await
    }
}

/// Adapts a `FileHandle` back into `File` so reads/writes preserve the mount's `FileRights`
/// and live `RevokeToken`.
struct CapFile(FileHandle);

#[async_trait]
impl File for CapFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        self.0.read(offset, length).await
    }

    async fn write(&self, offset: u64, bytes: Vec<u8>) -> Result<(), FileError> {
        self.0.write(offset, bytes).await
    }

    async fn append(&self, bytes: Vec<u8>) -> Result<(), FileError> {
        self.0.append(bytes).await
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        self.0.stat().await
    }

    async fn set_size(&self, size: u64) -> Result<(), FileError> {
        self.0.set_size(size).await
    }

    async fn sync(&self) -> Result<(), FileError> {
        self.0.sync().await
    }
}

fn cap_node_to_node(node: FsHandle) -> Node {
    match node {
        FsHandle::Dir(d) => Node::Directory(Arc::new(CapDir(d))),
        FsHandle::File(f) => Node::File(Arc::new(CapFile(f))),
    }
}

fn normalize_root_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn virtual_dir_metadata(path: &str) -> Metadata {
    let mut hash: u64 = 14695981039346656037;
    for byte in path.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(1099511628211);
    }
    Metadata {
        kind: Kind::Directory,
        size: 0,
        links: 1,
        accessed: None,
        modified: None,
        identity: (ROOT_DEV_ID, if path.is_empty() { 0 } else { hash.max(1) }),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use waos_cap_files::{DirHandle, DirRights, FileError, FsHandle, HostDirectory, OpenOptions};
    use waos_kernel::{Kernel, ProcessEnv, RevokeToken};

    use super::{namespace_root_cap, normalize_root_path};

    #[test]
    fn normalizes_parent_and_dot_segments_at_virtual_root() {
        assert_eq!(normalize_root_path("bin/.."), "");
        assert_eq!(normalize_root_path("/bin/.."), "");
        assert_eq!(normalize_root_path(".."), "");
        assert_eq!(normalize_root_path("home/sub/.."), "home");
        assert_eq!(normalize_root_path("home/./sub/../a.txt"), "home/a.txt");
    }

    #[tokio::test]
    async fn root_read_link_and_cap_dir_watch_work_through_namespace_root() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join(".config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("a.txt"), b"1\n").unwrap();

        let data_dir = DirHandle::new(
            Arc::new(HostDirectory::open(tmp.path()).unwrap()),
            DirRights::READ_WRITE,
            RevokeToken::never(),
        );
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let env = ProcessEnv::new().bind("/data", Arc::new(FsHandle::Dir(data_dir)));
        let proc = kernel.root_job().create_process("fs-test", env).unwrap();

        let root_cap = namespace_root_cap(proc);
        let root = root_cap.as_dir().unwrap();

        // Virtual root, mount point, subdirectory, and regular file all return Invalid (EINVAL).
        assert_eq!(root.read_link("").await, Err(FileError::Invalid));
        assert_eq!(root.read_link("data").await, Err(FileError::Invalid));
        assert_eq!(
            root.read_link("data/.config").await,
            Err(FileError::Invalid)
        );
        assert_eq!(
            root.read_link("data/.config/a.txt").await,
            Err(FileError::Invalid)
        );
        assert_eq!(root.read_link("data/nope").await, Err(FileError::NotFound));
        assert_eq!(root.read_link("missing").await, Err(FileError::NotFound));

        // Opening a mounted directory through "/" preserves file-watcher support.
        let FsHandle::Dir(opened_cfg) = root
            .open(
                "data/.config",
                OpenOptions {
                    read: true,
                    directory: true,
                    ..Default::default()
                },
                DirRights::READ_ONLY,
            )
            .await
            .unwrap()
        else {
            panic!("expected directory");
        };
        let mut watch = opened_cfg
            .watch(false, Duration::from_millis(20))
            .await
            .expect("CapDir must forward watch() to underlying HostDirectory");
        std::fs::write(cfg.join("b.txt"), b"2\n").unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), watch.recv())
            .await
            .expect("timed out waiting for watch batch")
            .expect("watch stream closed early");
        assert!(!batch.is_empty());
    }
}
