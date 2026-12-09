//! Runner-agnostic startup environment granted to a process.

use std::sync::Arc;

use crate::Object;

/// Initial capabilities, arguments, and environment variables granted to a process at startup.
/// Shared identically by Wasm runners, native Rust runners, and any future runner.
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

    /// Looks up a named initial capability matching type `T`.
    pub fn capability_by_name<T: ?Sized + Send + Sync + 'static>(
        &self,
        name: &str,
    ) -> Option<Arc<T>> {
        self.capabilities
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .and_then(|(_, obj)| obj.get::<T>())
    }

    /// Returns all initial capabilities matching type `T` in grant order.
    pub fn capabilities_of<T: ?Sized + Send + Sync + 'static>(&self) -> Vec<(String, Arc<T>)> {
        self.capabilities
            .iter()
            .filter_map(|(name, obj)| obj.get::<T>().map(|typed| (name.clone(), typed)))
            .collect()
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }

    pub fn env_vars(&self) -> &[(String, String)] {
        &self.env_vars
    }
}
