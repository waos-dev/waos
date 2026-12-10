//! Live virtual `"/"` root directory backed by `ProcessHandle::namespace()`.
//!
//! Exposing a single `"/"` preopen lets `wasi-libc` / Rust `std` programs see directories
//! dynamically bound into `ProcessHandle::namespace()` after `_start` (such as `/bin` granted via
//! `"packages.read"` or user-selected directories) without private libc hooks.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{
    DirHandle, DirRights, Directory, Entry, File, FileError, FileHandle, FsHandle, Kind, Metadata,
    Node, OpenOptions,
};
use waos_kernel::{ProcessHandle, RevokeGate};

const ROOT_DEV_ID: u64 = 0x7761_6f73_726f_6f74; // "waosroot"

/// Builds the single live `"/"` root `FsHandle` for `process`.
pub(crate) fn namespace_root_cap(process: ProcessHandle) -> Arc<FsHandle> {
    let gate = RevokeGate::new();
    let dir = DirHandle::new(
        Arc::new(NamespaceRootDir { process }),
        DirRights::READ_WRITE,
        gate.token(),
    );
    Arc::new(FsHandle::Dir(dir))
}

#[derive(Clone)]
struct NamespaceRootDir {
    process: ProcessHandle,
}

impl NamespaceRootDir {
    fn resolve_mount(&self, rel: &str) -> Result<(String, DirHandle, String), FileError> {
        let normalized = normalize_root_path(rel);
        let abs = format!("/{normalized}");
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

    fn top_level_entries(&self) -> Vec<Entry> {
        let mut names = BTreeSet::new();
        for (mount_path, node) in self.process.namespace().entries_under::<FsHandle>("/") {
            if mount_path == "/svc" || mount_path.starts_with("/svc/") {
                continue;
            }
            if !matches!(node.as_ref(), FsHandle::Dir(_)) {
                continue;
            }
            if let Some(first) = mount_path.trim_start_matches('/').split('/').next()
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
}

#[async_trait]
impl Directory for NamespaceRootDir {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let clean = normalize_root_path(path);
        if clean.is_empty() {
            return Ok(Node::Directory(Arc::new(self.clone())));
        }
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            dir.check_read()?;
            return Ok(Node::Directory(Arc::new(CapDir(dir))));
        }
        let requested = dir.rights();
        let node = dir.open(&rest, options, requested).await?;
        Ok(cap_node_to_node(node))
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        Ok(self.top_level_entries())
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        let clean = normalize_root_path(path);
        if clean.is_empty() {
            return Ok(root_metadata());
        }
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            dir.stat(".", follow_links).await
        } else {
            dir.stat(&rest, follow_links).await
        }
    }

    async fn create_directory(&self, path: &str) -> Result<(), FileError> {
        let (_, dir, rest) = self.resolve_mount(path)?;
        if rest.is_empty() {
            return Err(FileError::Exists);
        }
        dir.create_directory(&rest).await
    }

    async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        let (_, dir, rest) = self.resolve_mount(path)?;
        if rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        dir.remove_directory(&rest).await
    }

    async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        let (_, dir, rest) = self.resolve_mount(path)?;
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
        let (from_mount, from_dir, from_rest) = self.resolve_mount(from)?;
        if from_rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        if let Some(other_root) = to_dir.as_any().downcast_ref::<NamespaceRootDir>() {
            let (to_mount, dst_dir, to_rest) = other_root.resolve_mount(to)?;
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

fn root_metadata() -> Metadata {
    Metadata {
        kind: Kind::Directory,
        size: 0,
        links: 1,
        accessed: None,
        modified: None,
        identity: (ROOT_DEV_ID, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_root_path;

    #[test]
    fn normalizes_parent_and_dot_segments_at_virtual_root() {
        assert_eq!(normalize_root_path("bin/.."), "");
        assert_eq!(normalize_root_path("/bin/.."), "");
        assert_eq!(normalize_root_path(".."), "");
        assert_eq!(normalize_root_path("home/sub/.."), "home");
        assert_eq!(normalize_root_path("home/./sub/../a.txt"), "home/a.txt");
    }
}
