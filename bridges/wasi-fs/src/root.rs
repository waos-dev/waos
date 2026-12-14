//! Live virtual `"/"` root namespace resolver backed by `ProcessHandle::namespace()`.
//!
//! Exposing a single `"/"` preopen lets `wasi-libc` / Rust `std` programs see directories
//! dynamically bound into `ProcessHandle::namespace()` after `_start` (such as `/bin` granted via
//! `"packages.read"` or user-selected directories) without private libc hooks.
//!
//! Crossing a mount boundary returns the mount's real [`FsHandle`] directly—never a second
//! wrapper—so rights (`get-flags`), revocation (`RevokeToken`), file watching, and `rename-at`
//! operate on the authoritative capability handle.

use std::any::Any;
use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{
    DirHandle, DirRights, Directory, Entry, FileError, FsHandle, Kind, Metadata, Node, OpenOptions,
};
use waos_kernel::{ProcessHandle, RevokeGate};

use crate::bindings::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
use crate::convert::to_open_request;

const ROOT_DEV_ID: u64 = 0x7761_6f73_726f_6f74; // "waosroot"

/// Builds the single live `"/"` root `FsHandle` for `process`.
pub(crate) fn namespace_root_cap(process: ProcessHandle) -> Arc<FsHandle> {
    let gate = RevokeGate::new();
    let dir = DirHandle::new(
        Arc::new(NamespaceRootDir {
            process,
            prefix: String::new(),
        }),
        DirRights {
            read: true,
            write: false,
            mutate: true,
        },
        gate.token(),
    );
    Arc::new(FsHandle::Dir(dir))
}

#[derive(Clone)]
pub(crate) struct NamespaceRootDir {
    process: ProcessHandle,
    /// Normalized relative path from `"/"` (`""` for root, `"mounts"` for `"/mounts"`).
    prefix: String,
}

impl NamespaceRootDir {
    fn full_clean(&self, rel: &str) -> Result<String, FileError> {
        resolve_confined_path(&self.prefix, rel)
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

    /// Resolves a WASI `open-at` against this virtual namespace directory directly into the
    /// underlying mount's real [`FsHandle`] (with its own rights and `RevokeToken`), or into a
    /// narrower virtual prefix `NamespaceRootDir` when the path names an intermediate prefix.
    pub(crate) async fn open_handle(
        &self,
        parent_rights: DirRights,
        path_flags: PathFlags,
        path: &str,
        open_flags: OpenFlags,
        flags: DescriptorFlags,
    ) -> Result<FsHandle, FileError> {
        let clean = self.full_clean(path)?;
        if clean.is_empty() {
            let (options, requested) =
                to_open_request(parent_rights, path_flags, open_flags, flags);
            validate_virtual_dir_open(parent_rights, options, requested)?;
            return Ok(FsHandle::Dir(make_virtual_dir(
                self.process.clone(),
                String::new(),
                parent_rights.intersect(requested),
            )));
        }

        if let Ok((_, mount_dir, rest)) = self.resolve_mount(&clean) {
            // Effective authority crossing into `mount_dir` is bounded by both the virtual handle's
            // rights and the mount's real rights.
            let effective_parent = parent_rights.intersect(mount_dir.rights());
            let (options, requested) =
                to_open_request(effective_parent, path_flags, open_flags, flags);

            if rest.is_empty() {
                mount_dir.check_alive()?;
                if requested.read && !effective_parent.read {
                    return Err(FileError::AccessDenied);
                }
                let needs_mutate = requested.write
                    || requested.mutate
                    || options.write
                    || options.create
                    || options.truncate;
                if needs_mutate && !effective_parent.mutate {
                    return Err(FileError::ReadOnlyFileSystem);
                }
                if options.create && options.exclusive {
                    return Err(FileError::Exists);
                }
                if options.write || options.truncate {
                    return Err(FileError::IsDirectory);
                }
                return Ok(FsHandle::Dir(
                    mount_dir.restrict(effective_parent.intersect(requested)),
                ));
            }

            let scoped = mount_dir.restrict(effective_parent);
            return scoped.open(&rest, options, requested).await;
        }

        if self.has_virtual_children(&clean) {
            let (options, requested) =
                to_open_request(parent_rights, path_flags, open_flags, flags);
            validate_virtual_dir_open(parent_rights, options, requested)?;
            return Ok(FsHandle::Dir(make_virtual_dir(
                self.process.clone(),
                clean,
                parent_rights.intersect(requested),
            )));
        }

        Err(FileError::NotFound)
    }

    /// Resolves a path relative to this virtual namespace directory to `(mount_path, dir, rest)`
    /// for operations like `rename-at` that need the underlying real [`DirHandle`].
    pub(crate) fn resolve_rename_target(
        &self,
        parent_rights: DirRights,
        path: &str,
    ) -> Result<(String, DirHandle, String), FileError> {
        let clean = self.full_clean(path)?;
        let (mount_path, mount_dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        let scoped = mount_dir.restrict(parent_rights.intersect(mount_dir.rights()));
        Ok((mount_path, scoped, rest))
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

fn make_virtual_dir(process: ProcessHandle, prefix: String, rights: DirRights) -> DirHandle {
    let gate = RevokeGate::new();
    DirHandle::new(
        Arc::new(NamespaceRootDir { process, prefix }),
        rights,
        gate.token(),
    )
}

fn validate_virtual_dir_open(
    parent_rights: DirRights,
    options: OpenOptions,
    requested: DirRights,
) -> Result<(), FileError> {
    if requested.read && !parent_rights.read {
        return Err(FileError::AccessDenied);
    }
    let needs_mutate =
        requested.write || requested.mutate || options.write || options.create || options.truncate;
    if needs_mutate && !parent_rights.mutate {
        return Err(FileError::ReadOnlyFileSystem);
    }
    if options.create && options.exclusive {
        return Err(FileError::Exists);
    }
    if options.write || options.truncate {
        return Err(FileError::IsDirectory);
    }
    Ok(())
}

#[async_trait]
impl Directory for NamespaceRootDir {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        let clean = self.full_clean(path)?;
        if clean.is_empty() || self.has_virtual_children(&clean) {
            if options.write || options.create || options.truncate {
                return Err(FileError::IsDirectory);
            }
            return Ok(Node::Directory(Arc::new(NamespaceRootDir {
                process: self.process.clone(),
                prefix: clean,
            })));
        }
        // Callers inside `bridges/wasi-fs` always cross mounts via `NamespaceRootDir::open_handle`
        // so the real `FsHandle` is returned without double-wrapping.
        Err(FileError::NotFound)
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        Ok(self.child_entries(&self.prefix))
    }

    async fn stat(&self, path: &str, follow_links: bool) -> Result<Metadata, FileError> {
        let clean = self.full_clean(path)?;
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
        let clean = self.full_clean(path)?;
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            return Err(FileError::Exists);
        }
        dir.create_directory(&rest).await
    }

    async fn remove_directory(&self, path: &str) -> Result<(), FileError> {
        let clean = self.full_clean(path)?;
        let (_, dir, rest) = self.resolve_mount(&clean)?;
        if rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        dir.remove_directory(&rest).await
    }

    async fn remove_file(&self, path: &str) -> Result<(), FileError> {
        let clean = self.full_clean(path)?;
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
        let from_clean = self.full_clean(from)?;
        let (from_mount, from_dir, from_rest) = self.resolve_mount(&from_clean)?;
        if from_rest.is_empty() {
            return Err(FileError::ReadOnlyFileSystem);
        }
        if let Some(other_root) = to_dir.as_any().downcast_ref::<NamespaceRootDir>() {
            let to_clean = other_root.full_clean(to)?;
            let (to_mount, dst_dir, to_rest) = other_root.resolve_mount(&to_clean)?;
            if to_rest.is_empty() {
                return Err(FileError::ReadOnlyFileSystem);
            }
            if from_mount != to_mount {
                return Err(FileError::CrossDevice);
            }
            return from_dir.rename_to(&from_rest, &dst_dir, &to_rest).await;
        }
        Err(FileError::CrossDevice)
    }

    async fn read_link(&self, path: &str) -> Result<String, FileError> {
        let clean = self.full_clean(path)?;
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

/// Resolves `rel` strictly confined within `prefix` (no leading `/`, no `..` escaping `prefix`).
fn resolve_confined_path(prefix: &str, rel: &str) -> Result<String, FileError> {
    if rel.starts_with('/') {
        return Err(FileError::AccessDenied);
    }
    let mut rel_parts: Vec<&str> = Vec::new();
    for segment in rel.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if rel_parts.pop().is_none() {
                    return Err(FileError::AccessDenied);
                }
            }
            other => rel_parts.push(other),
        }
    }
    if prefix.is_empty() {
        Ok(rel_parts.join("/"))
    } else if rel_parts.is_empty() {
        Ok(prefix.to_owned())
    } else {
        Ok(format!("{prefix}/{}", rel_parts.join("/")))
    }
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

    use waos_cap_files::{DirHandle, DirRights, FileError, FsHandle, HostDirectory};
    use waos_kernel::{Kernel, ProcessEnv, RevokeGate, RevokeToken};

    use crate::bindings::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
    use crate::convert::to_descriptor_flags;

    use super::{NamespaceRootDir, namespace_root_cap, resolve_confined_path};

    #[test]
    fn confined_path_rejects_absolute_and_parent_escape() {
        assert_eq!(resolve_confined_path("", "bin/.."), Ok(String::new()));
        assert_eq!(resolve_confined_path("", "home/sub/.."), Ok("home".into()));
        assert_eq!(
            resolve_confined_path("", "home/./sub/../a.txt"),
            Ok("home/a.txt".into())
        );
        assert_eq!(
            resolve_confined_path("mounts", "a/sub/.."),
            Ok("mounts/a".into())
        );
        assert_eq!(
            resolve_confined_path("", "/bin/.."),
            Err(FileError::AccessDenied)
        );
        assert_eq!(
            resolve_confined_path("", ".."),
            Err(FileError::AccessDenied)
        );
        assert_eq!(
            resolve_confined_path("mounts", "../data/secret"),
            Err(FileError::AccessDenied)
        );
        assert_eq!(
            resolve_confined_path("mounts", "/data/secret"),
            Err(FileError::AccessDenied)
        );
    }

    #[tokio::test]
    async fn root_open_returns_real_mount_handles_with_accurate_rights_and_revocation() {
        let rw_tmp = tempfile::tempdir().unwrap();
        let ro_tmp = tempfile::tempdir().unwrap();
        let cfg = rw_tmp.path().join(".config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("a.txt"), b"1\n").unwrap();
        std::fs::write(ro_tmp.path().join("readonly.txt"), b"ro\n").unwrap();

        let ro_gate = RevokeGate::new();
        let data_dir = DirHandle::new(
            Arc::new(HostDirectory::open(rw_tmp.path()).unwrap()),
            DirRights::READ_WRITE,
            RevokeToken::never(),
        );
        let bin_dir = DirHandle::new(
            Arc::new(HostDirectory::open(ro_tmp.path()).unwrap()),
            DirRights::READ_ONLY,
            ro_gate.token(),
        );
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let env = ProcessEnv::new()
            .bind("/data", Arc::new(FsHandle::Dir(data_dir)))
            .bind("/bin", Arc::new(FsHandle::Dir(bin_dir)));
        let proc = kernel.root_job().create_process("fs-test", env).unwrap();

        let root_cap = namespace_root_cap(proc);
        let root = root_cap.as_dir().unwrap();
        let ns_root = root.downcast_inner::<NamespaceRootDir>().unwrap();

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

        // Opening a read-only mount with O_RDONLY reports READ only (no MUTATE_DIRECTORY).
        let opened_bin = ns_root
            .open_handle(
                root.rights(),
                PathFlags::empty(),
                "bin",
                OpenFlags::DIRECTORY,
                DescriptorFlags::READ,
            )
            .await
            .unwrap();
        assert_eq!(to_descriptor_flags(&opened_bin), DescriptorFlags::READ);

        // Requesting MUTATE_DIRECTORY on a read-only mount fails immediately with ReadOnly.
        assert_eq!(
            ns_root
                .open_handle(
                    root.rights(),
                    PathFlags::empty(),
                    "bin",
                    OpenFlags::DIRECTORY,
                    DescriptorFlags::READ | DescriptorFlags::MUTATE_DIRECTORY,
                )
                .await
                .err(),
            Some(FileError::ReadOnlyFileSystem)
        );

        // Opening an existing file for WRITE on a read-only mount fails immediately.
        assert_eq!(
            ns_root
                .open_handle(
                    root.rights(),
                    PathFlags::empty(),
                    "bin/readonly.txt",
                    OpenFlags::empty(),
                    DescriptorFlags::WRITE,
                )
                .await
                .err(),
            Some(FileError::ReadOnlyFileSystem)
        );

        // Revoking the /bin mount immediately revokes handles opened through "/".
        ro_gate.revoke();
        assert_eq!(
            opened_bin.as_dir().unwrap().entries().await,
            Err(FileError::Revoked)
        );

        // Opening a writable subdir with O_RDONLY|O_DIRECTORY inherits mutate and supports watch.
        let opened_cfg = ns_root
            .open_handle(
                root.rights(),
                PathFlags::empty(),
                "data/.config",
                OpenFlags::DIRECTORY,
                DescriptorFlags::READ,
            )
            .await
            .unwrap();
        assert_eq!(
            to_descriptor_flags(&opened_cfg),
            DescriptorFlags::READ | DescriptorFlags::MUTATE_DIRECTORY
        );
        let cfg_dir = opened_cfg.as_dir().unwrap();
        let mut watch = cfg_dir
            .watch(false, Duration::from_millis(20))
            .await
            .expect("opened subdir must be real HostDirectory supporting watch()");
        std::fs::write(cfg.join("b.txt"), b"2\n").unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(2), watch.recv())
            .await
            .expect("timed out waiting for watch batch")
            .expect("watch stream closed early");
        assert!(!batch.is_empty());

        // Removing files via the O_RDONLY|O_DIRECTORY opened subdir succeeds (POSIX remove_dir_all).
        cfg_dir.remove_file("a.txt").await.unwrap();
        assert!(!cfg.join("a.txt").exists());
    }
}
