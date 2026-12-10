//! Runner-agnostic package capability (`waos-cap-packages`).
//!
//! Zero Wasmtime dependency:
//! - `PackageManifest` & `ComponentSpec`: multi-component package metadata (`manifest.toml`).
//! - `PackageStore`, `DirPackageStore`, `ScopedPackageStore`: storage + allowlist + live revocation.
//! - `PackageRunner` trait & `PackageResolver`: resolves `id` / `id#component`, dispatches to the
//!   configured runner, and automatically mounts the package's own read-only root at `/fs/pkg`.

mod manifest;
mod resolver;
mod store;

use std::fmt;

pub use manifest::{ComponentSpec, PackageManifest, Presentation};
pub use resolver::{PackageResolver, PackageRunner};
pub use store::{DirPackageStore, Package, PackageStore, ScopedPackageStore};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageError {
    NotFound(String),
    ComponentNotFound { package: String, component: String },
    AmbiguousDefault(String),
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
            PackageError::InvalidManifest(msg) => write!(f, "invalid manifest: {msg}"),
            PackageError::Revoked => f.write_str("package store capability revoked"),
            PackageError::Io(msg) => write!(f, "package I/O error: {msg}"),
        }
    }
}

impl std::error::Error for PackageError {}
