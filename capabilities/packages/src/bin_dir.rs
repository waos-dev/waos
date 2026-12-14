//! Virtual read-only `/bin` directory projection (`PackageBinDir`) and `PackageBinResolver`
//! backed directly by a `PackageStore`.
//!
//! Exposes all installed package components (both terminal and window) as virtual files under
//! `/fs/bin` so POSIX shells (`PATH=/bin`, `ls /bin`, `command -v`, tab completion) discover
//! commands through standard WASI filesystem APIs while keeping `PackageStore` as the single
//! source of truth.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{Directory, Entry, File, FileError, Kind, Metadata, Node, OpenOptions};
use waos_cap_spawn::{Executable, ProgramResolver, SpawnError};

use crate::{PackageError, PackageStore};

/// Canonical namespace mount path for the virtual command directory.
pub const BIN_MOUNT_PATH: &str = "/bin";

const BIN_DEV_ID: u64 = 0x7761_6f73_6269_6e00; // "waosbin\0"

/// Collects all launchable package commands from `store` as `command_name -> "pkg://..."`.
/// Namespaced IDs take precedence over legacy bare IDs. Within each group, the first ID
/// in alphabetical order wins.
pub async fn list_commands(
    store: &dyn PackageStore,
) -> Result<BTreeMap<String, String>, PackageError> {
    let mut manifests = store.list().await?;
    manifests.sort_by(|a, b| (!a.id.contains('/'), &a.id).cmp(&(!b.id.contains('/'), &b.id)));

    let mut commands = BTreeMap::new();
    for pkg in manifests {
        for (cmd_name, pkg_url) in pkg.command_entries() {
            commands.entry(cmd_name).or_insert(pkg_url);
        }
    }
    Ok(commands)
}

/// Read-only `Directory` implementation projecting installed package commands as virtual files.
#[derive(Clone)]
pub struct PackageBinDir {
    store: Arc<dyn PackageStore>,
}

impl PackageBinDir {
    pub fn new(store: Arc<dyn PackageStore>) -> Self {
        Self { store }
    }

    async fn commands(&self) -> Result<BTreeMap<String, String>, FileError> {
        list_commands(self.store.as_ref())
            .await
            .map_err(map_pkg_error)
    }
}

#[async_trait]
impl Directory for PackageBinDir {
    fn as_any(&self) -> &dyn Any {
        self
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<Node, FileError> {
        if options.write || options.create || options.truncate {
            return Err(FileError::ReadOnlyFileSystem);
        }
        let clean = normalize_rel(path)?;
        if clean.is_empty() {
            return Ok(Node::Directory(Arc::new(self.clone())));
        }
        if options.directory {
            return Err(FileError::NotDirectory);
        }
        let commands = self.commands().await?;
        let url = commands.get(clean).ok_or(FileError::NotFound)?;
        let content = format!("{url}\n");
        Ok(Node::File(Arc::new(VirtualCommandFile {
            bytes: content.into_bytes(),
            identity: (BIN_DEV_ID, stable_hash(clean)),
        })))
    }

    async fn entries(&self) -> Result<Vec<Entry>, FileError> {
        let commands = self.commands().await?;
        Ok(commands
            .into_keys()
            .map(|name| Entry {
                name,
                kind: Kind::File,
            })
            .collect())
    }

    async fn stat(&self, path: &str, _follow_links: bool) -> Result<Metadata, FileError> {
        let clean = normalize_rel(path)?;
        if clean.is_empty() {
            return Ok(dir_metadata());
        }
        let commands = self.commands().await?;
        let url = commands.get(clean).ok_or(FileError::NotFound)?;
        Ok(file_metadata(
            (url.len() + 1) as u64,
            (BIN_DEV_ID, stable_hash(clean)),
        ))
    }

    async fn create_directory(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn remove_directory(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn remove_file(&self, _path: &str) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn rename_to(
        &self,
        _from: &str,
        _to_dir: &dyn Directory,
        _to: &str,
    ) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }
}

/// `ProgramResolver` for `bin://<cmd>` (and `/bin/<cmd>`) that looks up `<cmd>` in `PackageStore`
/// and delegates to the underlying `pkg://` `ProgramResolver`.
pub struct PackageBinResolver {
    store: Arc<dyn PackageStore>,
    pkg_resolver: Arc<dyn ProgramResolver>,
}

impl PackageBinResolver {
    pub fn new(store: Arc<dyn PackageStore>, pkg_resolver: Arc<dyn ProgramResolver>) -> Self {
        Self {
            store,
            pkg_resolver,
        }
    }
}

#[async_trait]
impl ProgramResolver for PackageBinResolver {
    async fn resolve(&self, target: &str) -> Result<Arc<dyn Executable>, SpawnError> {
        let cmd = target.strip_prefix("/bin/").unwrap_or(target);
        if cmd.is_empty() || cmd.contains('/') {
            return Err(SpawnError::InvalidUrl(target.to_owned()));
        }
        let commands = list_commands(self.store.as_ref())
            .await
            .map_err(|e| SpawnError::Other(e.to_string()))?;
        let pkg_url = commands
            .get(cmd)
            .ok_or_else(|| SpawnError::NotFound(target.to_owned()))?;
        let pkg_ref = pkg_url
            .strip_prefix("pkg://")
            .ok_or_else(|| SpawnError::InvalidUrl(pkg_url.clone()))?;
        self.pkg_resolver.resolve(pkg_ref).await
    }
}

struct VirtualCommandFile {
    bytes: Vec<u8>,
    identity: (u64, u64),
}

#[async_trait]
impl File for VirtualCommandFile {
    async fn read(&self, offset: u64, length: usize) -> Result<Vec<u8>, FileError> {
        let start = usize::try_from(offset).unwrap_or(self.bytes.len());
        if start >= self.bytes.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(length).min(self.bytes.len());
        Ok(self.bytes[start..end].to_vec())
    }

    async fn write(&self, _offset: u64, _bytes: Vec<u8>) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn append(&self, _bytes: Vec<u8>) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        Ok(file_metadata(self.bytes.len() as u64, self.identity))
    }

    async fn set_size(&self, _size: u64) -> Result<(), FileError> {
        Err(FileError::ReadOnlyFileSystem)
    }
}

fn normalize_rel(path: &str) -> Result<&str, FileError> {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok("");
    }
    if trimmed.contains('/') || trimmed == ".." {
        return Err(FileError::NotFound);
    }
    Ok(trimmed)
}

fn map_pkg_error(err: PackageError) -> FileError {
    match err {
        PackageError::Revoked => FileError::Revoked,
        PackageError::NotFound(_) | PackageError::ComponentNotFound { .. } => FileError::NotFound,
        _ => FileError::Io(err.to_string()),
    }
}

fn dir_metadata() -> Metadata {
    Metadata {
        kind: Kind::Directory,
        size: 0,
        links: 1,
        accessed: None,
        modified: None,
        identity: (BIN_DEV_ID, 0),
    }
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

fn stable_hash(name: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DirPackageStore;
    use waos_cap_files::HostDirectory;

    #[tokio::test]
    async fn namespaced_command_takes_precedence_over_legacy_package() {
        let root = tempfile::tempdir().unwrap();
        for id in ["brush", "waos.app/brush"] {
            let dir = root.path().join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("manifest.toml"),
                format!(
                    r#"
id = "{id}"
name = "Brush"
[components.brush]
entry = "bin/brush.wasm"
"#
                ),
            )
            .unwrap();
        }
        let store = DirPackageStore::new(Arc::new(HostDirectory::open(root.path()).unwrap()));

        let commands = list_commands(&store).await.unwrap();

        assert_eq!(commands["brush"], "pkg://waos.app/brush#brush");
    }
}
