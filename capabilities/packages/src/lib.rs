//! Runner-agnostic package capability (`waos-cap-packages`).
//!
//! Zero Wasmtime dependency:
//! - `PackageManifest` & `ComponentSpec`: multi-component package metadata (`manifest.toml`).
//! - `PackageStore`, `DirPackageStore`, `ScopedPackageStore`: storage + allowlist + live revocation.
//! - `PackageRunner` trait & `PackageResolver`: resolves `id` / `id#component`, dispatches to the
//!   configured runner, and automatically mounts the package's own read-only root at `/fs/pkg`.

mod archive;
mod bin_dir;
mod manager;
mod manifest;
mod resolver;
mod source;
mod store;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_files::{DirHandle, DirRights, FsHandle};
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate};

pub use archive::{
    WAPK_EXTENSION, WapkMetadata, inspect_wapk_file, install_bare_wasm_bytes,
    install_package_directory, install_wapk_bytes, install_wapk_bytes_for_id, install_wapk_file,
    pack_directory, uninstall_package,
};
pub use bin_dir::{BIN_MOUNT_PATH, PackageBinDir, PackageBinResolver, list_commands};
pub use manager::{
    CAP_PACKAGES_MANAGE, HostPackageManager, InstallProgress, PackageManageHandle,
    PackageManageProvider, PackageManager, ProgressCallback,
};
pub use manifest::{ComponentSpec, PackageManifest, Presentation, package_file_stem};
pub use resolver::{PackageResolver, PackageRunner};
pub use source::{
    DEFAULT_OFFICIAL_SOURCE, INDEX_FILE, PackageSourceLocation, SOURCES_FILE, SourceIndex,
    SourcePackage, SourcesConfig, build_source_index, direct_source_for_package_id,
    install_from_local_source, install_verified_wapk_bytes, install_verified_wapk_bytes_for,
    resolve_relative_url, resolve_source_location, sha256_hex,
};
pub use store::{
    DirPackageStore, Package, PackageStore, ScopedPackageStore, resolve_installed_package,
};

/// Permission capability identifier for reading/listing installed packages.
/// Approval binds both `/svc/packages.read` (API) and `/fs/bin` (virtual command directory)
/// under a single `RevokeGate`.
pub const CAP_PACKAGES_READ: &str = "packages.read";

/// `CapabilityProvider` that grants a revocable `ScopedPackageStore` at `/svc/packages.read`
/// alongside its read-only `/fs/bin` directory projection.
pub struct PackageReadProvider {
    store: Arc<dyn PackageStore>,
}

impl PackageReadProvider {
    pub fn new(store: Arc<dyn PackageStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl CapabilityProvider for PackageReadProvider {
    fn capability(&self) -> &str {
        CAP_PACKAGES_READ
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let scoped: Arc<dyn PackageStore> =
            Arc::new(ScopedPackageStore::all(self.store.clone(), gate.token()));
        let bin_dir = DirHandle::new(
            Arc::new(PackageBinDir::new(scoped.clone())),
            DirRights::READ_ONLY,
            gate.token(),
        );
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_PACKAGES_READ), scoped)
            .bind(BIN_MOUNT_PATH, Arc::new(FsHandle::Dir(bin_dir)))
            .with_revoke(gate))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageError {
    NotFound(String),
    ComponentNotFound {
        package: String,
        component: String,
    },
    AmbiguousDefault(String),
    Ambiguous {
        query: String,
        candidates: Vec<String>,
    },
    InvalidManifest(String),
    Revoked,
    Io(String),
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackageError::NotFound(id) => write!(f, "package not found: `{id}`"),
            PackageError::ComponentNotFound { package, component } => {
                write!(
                    f,
                    "component `{component}` not found in package `{package}`"
                )
            }
            PackageError::AmbiguousDefault(id) => {
                write!(f, "package `{id}` has multiple components and no `default`")
            }
            PackageError::Ambiguous { query, candidates } => {
                write!(
                    f,
                    "ambiguous package name `{query}` (matches: {}; specify full package id)",
                    candidates.join(", ")
                )
            }
            PackageError::InvalidManifest(msg) => write!(f, "invalid manifest: {msg}"),
            PackageError::Revoked => f.write_str("package store capability revoked"),
            PackageError::Io(msg) => write!(f, "package I/O error: {msg}"),
        }
    }
}

impl std::error::Error for PackageError {}
