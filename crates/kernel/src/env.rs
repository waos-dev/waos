//! Runner-agnostic startup environment (`ProcessEnv`) and path-based `Namespace`.
//!
//! Every entry in a process's `Namespace` maps a normalized absolute path (such as `/fs/home`
//! or `/svc/clocks.monotonic`) to a `Handle` stored in `Process::handles()`.
//! Lookups always locate by path first; `HandleTable::get::<T>` only verifies the type.

use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::{HandleError, HandleId, HandleTable, Object};

/// Initial namespace entries, arguments, environment variables, and unforgeable program identity
/// for a new `Process`.
#[derive(Default)]
pub struct ProcessEnv {
    pub(crate) identity: Option<String>,
    pub(crate) entries: Vec<(String, Object)>,
    pub(crate) args: Vec<String>,
    pub(crate) env_vars: Vec<(String, String)>,
}

impl ProcessEnv {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the unforgeable program identity (typically the canonical package ID) used by
    /// permission brokerage and revocation, independent of the human-readable process `name`.
    pub fn with_identity(mut self, identity: impl Into<String>) -> Self {
        self.identity = Some(identity.into());
        self
    }

    /// Binds `object` at `path` in the process's namespace (e.g. `"/fs/home"`, `"/svc/random"`).
    pub fn bind(mut self, path: impl Into<String>, object: impl Into<Object>) -> Self {
        self.entries.push((path.into(), object.into()));
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn env_var(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env_vars.push((key.into(), val.into()));
        self
    }
}

/// A process's path-to-`Handle` namespace (analogous to Fuchsia's process namespace).
/// Holds `(path, Handle)` entries backed by the process's single `HandleTable`.
/// Supports dynamic `bind` / `unbind` so capabilities can be granted or revoked at runtime.
pub struct Namespace {
    entries: RwLock<Vec<(String, HandleId)>>,
    handles: Arc<HandleTable>,
}

impl Namespace {
    /// Returns the canonical namespace path for a service capability (`"/svc/<name>"`).
    pub fn service_path(name: &str) -> String {
        let name = name.trim_start_matches('/');
        format!("/svc/{name}")
    }

    pub(crate) fn install(raw_entries: Vec<(String, Object)>, handles: Arc<HandleTable>) -> Self {
        let mut entries: Vec<(String, HandleId)> = Vec::with_capacity(raw_entries.len());
        for (path, object) in raw_entries {
            let handle = handles.add(object).expect("fresh handle table is open");
            if let Some((_, existing)) = entries.iter_mut().find(|(p, _)| *p == path) {
                let old = std::mem::replace(existing, handle);
                let _ = handles.close(old);
            } else {
                entries.push((path, handle));
            }
        }
        Self {
            entries: RwLock::new(entries),
            handles,
        }
    }

    /// Dynamically binds `object` at `path` in this namespace, replacing any previous binding
    /// at the same path.
    pub fn bind(
        &self,
        path: impl Into<String>,
        object: impl Into<Object>,
    ) -> Result<HandleId, HandleError> {
        let path = path.into();
        let handle = self.handles.add(object)?;
        let old = {
            let mut entries = self.write();
            if let Some((_, existing)) = entries.iter_mut().find(|(p, _)| *p == path) {
                Some(std::mem::replace(existing, handle))
            } else {
                entries.push((path, handle));
                None
            }
        };
        if let Some(old_handle) = old {
            let _ = self.handles.close(old_handle);
        }
        Ok(handle)
    }

    /// Removes the binding at `path` and closes its handle. Returns `true` if an entry existed.
    pub fn unbind(&self, path: &str) -> bool {
        let removed = {
            let mut entries = self.write();
            entries
                .iter()
                .position(|(p, _)| p == path)
                .map(|idx| entries.remove(idx).1)
        };
        if let Some(handle) = removed {
            let _ = self.handles.close(handle);
            true
        } else {
            false
        }
    }

    /// Lists all paths bound in this namespace in binding order.
    pub fn paths(&self) -> Vec<String> {
        self.read().iter().map(|(p, _)| p.clone()).collect()
    }

    /// Returns the `Handle` bound at exact `path`.
    pub fn handle(&self, path: &str) -> Option<HandleId> {
        self.read()
            .iter()
            .rev()
            .find(|(p, _)| p == path)
            .map(|(_, h)| *h)
    }

    /// Resolves the capability at exact `path` from the process's `HandleTable`, verifying `T`.
    pub fn get<T: ?Sized + Send + Sync + 'static>(&self, path: &str) -> Option<Arc<T>> {
        let handle = self.handle(path)?;
        self.handles.get::<T>(handle).ok()
    }

    /// Returns all entries strictly under `prefix` (e.g. `"/fs"` yields `("/home", cap)` for
    /// `"/fs/home"`), in binding order. Never scans outside `prefix`.
    pub fn entries_under<T: ?Sized + Send + Sync + 'static>(
        &self,
        prefix: &str,
    ) -> Vec<(String, Arc<T>)> {
        let prefix = prefix.trim_end_matches('/');
        self.read()
            .iter()
            .filter_map(|(path, handle)| {
                let relative = strip_path_prefix(path, prefix)?;
                let typed = self.handles.get::<T>(*handle).ok()?;
                Some((relative.to_owned(), typed))
            })
            .collect()
    }

    fn read(&self) -> RwLockReadGuard<'_, Vec<(String, HandleId)>> {
        self.entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Vec<(String, HandleId)>> {
        self.entries
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn strip_path_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(prefix)?;
    if rest.starts_with('/') {
        Some(rest)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_bind_replace_and_unbind() {
        let handles = Arc::new(HandleTable::default());
        let ns = Namespace::install(Vec::new(), handles);

        assert!(ns.get::<u32>("/svc/demo").is_none());

        ns.bind("/svc/demo", Arc::new(1u32)).unwrap();
        assert_eq!(*ns.get::<u32>("/svc/demo").unwrap(), 1);
        assert_eq!(ns.paths(), vec!["/svc/demo"]);

        // Re-binding the same path replaces the value without duplicating the path.
        ns.bind("/svc/demo", Arc::new(2u32)).unwrap();
        assert_eq!(*ns.get::<u32>("/svc/demo").unwrap(), 2);
        assert_eq!(ns.paths(), vec!["/svc/demo"]);

        assert!(ns.unbind("/svc/demo"));
        assert!(!ns.unbind("/svc/demo"));
        assert!(ns.get::<u32>("/svc/demo").is_none());
        assert!(ns.paths().is_empty());
    }
}
