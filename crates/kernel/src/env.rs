//! Runner-agnostic startup environment and handle-backed `StartupTable`.
//!
//! When a process starts, `ProcessEnv::install` places every initial capability into
//! `Process::handles()`, returning a `StartupTable` that maps names to `Handle`s.
//! `Process::handles()` is therefore the single owner of every capability a process holds.

use std::sync::Arc;

use crate::{Handle, HandleError, Object, Process};

/// Initial capabilities, arguments, and environment variables prepared before a process starts.
#[derive(Default)]
pub struct ProcessEnv {
    capabilities: Vec<(String, Object)>,
    args: Vec<String>,
    env_vars: Vec<(String, String)>,
}

impl ProcessEnv {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn capability(mut self, name: impl Into<String>, object: impl Into<Object>) -> Self {
        self.capabilities.push((name.into(), object.into()));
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

    /// Installs every initial capability into `process.handles()`, returning a handle index.
    /// Rolls back inserted handles if `process` has already ended.
    pub fn install(self, process: &Process) -> Result<StartupTable, HandleError> {
        let mut entries = Vec::with_capacity(self.capabilities.len());
        for (name, object) in self.capabilities {
            match process.handles().add(object) {
                Ok(handle) => entries.push((name, handle)),
                Err(err) => {
                    for (_, h) in entries {
                        let _ = process.handles().close(h);
                    }
                    return Err(err);
                }
            }
        }
        Ok(StartupTable {
            entries,
            args: self.args,
            env_vars: self.env_vars,
        })
    }
}

/// Name-to-`Handle` index for a started process's initial capabilities.
/// Holds only `Handle` numbers; the actual objects live exclusively in `Process::handles()`.
pub struct StartupTable {
    entries: Vec<(String, Handle)>,
    args: Vec<String>,
    env_vars: Vec<(String, String)>,
}

impl StartupTable {
    /// Returns the kernel `Handle` registered under `name` (e.g. for explicit `spawn` delegation).
    pub fn handle(&self, name: &str) -> Option<Handle> {
        self.entries
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, h)| *h)
    }

    /// Resolves a named initial capability from `process.handles()` as `Arc<T>`.
    pub fn get<T: ?Sized + Send + Sync + 'static>(
        &self,
        process: &Process,
        name: &str,
    ) -> Option<Arc<T>> {
        let handle = self.handle(name)?;
        process.handles().get::<T>(handle).ok()
    }

    /// Resolves all initial capabilities matching `T` from `process.handles()` in grant order.
    pub fn all_of<T: ?Sized + Send + Sync + 'static>(
        &self,
        process: &Process,
    ) -> Vec<(String, Arc<T>)> {
        self.entries
            .iter()
            .filter_map(|(name, handle)| {
                process
                    .handles()
                    .get::<T>(*handle)
                    .ok()
                    .map(|typed| (name.clone(), typed))
            })
            .collect()
    }

    /// Returns all installed `Handle`s (e.g. for rolling back if process start fails).
    pub fn handle_list(&self) -> Vec<Handle> {
        self.entries.iter().map(|(_, h)| *h).collect()
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    pub fn env_vars(&self) -> &[(String, String)] {
        &self.env_vars
    }
}
