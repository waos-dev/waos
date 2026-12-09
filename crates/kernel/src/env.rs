//! Runner-agnostic startup environment (`ProcessEnv`) and path-based `Namespace`.
//!
//! Every entry in a process's `Namespace` maps a normalized absolute path (such as `/fs/home`
//! or `/svc/clocks.monotonic`) to a `Handle` stored in `Process::handles()`.
//! Lookups always locate by path first; `HandleTable::get::<T>` only verifies the type.

use std::sync::Arc;

use crate::{Handle, HandleTable, Object};

/// Initial namespace entries, arguments, and environment variables for a new `Process`.
#[derive(Default)]
pub struct ProcessEnv {
    pub(crate) entries: Vec<(String, Object)>,
    pub(crate) args: Vec<String>,
    pub(crate) env_vars: Vec<(String, String)>,
}

impl ProcessEnv {
    pub fn new() -> Self {
        Self::default()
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
pub struct Namespace {
    entries: Vec<(String, Handle)>,
    handles: Arc<HandleTable>,
}

impl Namespace {
    pub(crate) fn install(raw_entries: Vec<(String, Object)>, handles: Arc<HandleTable>) -> Self {
        let mut entries = Vec::with_capacity(raw_entries.len());
        for (path, object) in raw_entries {
            let handle = handles.add(object).expect("fresh handle table is open");
            entries.push((path, handle));
        }
        Self { entries, handles }
    }

    /// Lists all paths bound in this namespace in binding order.
    pub fn paths(&self) -> Vec<String> {
        self.entries.iter().map(|(p, _)| p.clone()).collect()
    }

    /// Returns the `Handle` bound at exact `path`.
    pub fn handle(&self, path: &str) -> Option<Handle> {
        self.entries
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
        self.entries
            .iter()
            .filter_map(|(path, handle)| {
                let relative = strip_path_prefix(path, prefix)?;
                let typed = self.handles.get::<T>(*handle).ok()?;
                Some((relative.to_owned(), typed))
            })
            .collect()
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
