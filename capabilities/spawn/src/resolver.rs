//! URL scheme-based program resolvers (`ProgramResolver`, `SchemeResolver`, `InMemoryResolver`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::{Executable, SpawnError};

/// Resolves a program identifier or URL (e.g. `builtin://echo`, `wasm://demo`) to an `Executable`.
#[async_trait]
pub trait ProgramResolver: Send + Sync + 'static {
    async fn resolve(&self, target: &str) -> Result<Arc<dyn Executable>, SpawnError>;
}

/// Dispatches `scheme://rest` URLs to per-scheme `ProgramResolver` implementations.
#[derive(Default)]
pub struct SchemeResolver {
    schemes: HashMap<String, Arc<dyn ProgramResolver>>,
}

impl SchemeResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_scheme(
        mut self,
        scheme: impl Into<String>,
        resolver: Arc<dyn ProgramResolver>,
    ) -> Self {
        self.schemes.insert(scheme.into(), resolver);
        self
    }
}

#[async_trait]
impl ProgramResolver for SchemeResolver {
    async fn resolve(&self, url: &str) -> Result<Arc<dyn Executable>, SpawnError> {
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| SpawnError::InvalidUrl(url.to_owned()))?;
        let resolver = self
            .schemes
            .get(scheme)
            .ok_or_else(|| SpawnError::NotFound(url.to_owned()))?;
        resolver.resolve(rest).await
    }
}

/// In-memory allowlist mapping exact names to `Executable` implementations.
#[derive(Default)]
pub struct InMemoryResolver {
    entries: HashMap<String, Arc<dyn Executable>>,
}

impl InMemoryResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, name: impl Into<String>, executable: Arc<dyn Executable>) -> Self {
        self.entries.insert(name.into(), executable);
        self
    }
}

#[async_trait]
impl ProgramResolver for InMemoryResolver {
    async fn resolve(&self, name: &str) -> Result<Arc<dyn Executable>, SpawnError> {
        self.entries
            .get(name)
            .cloned()
            .ok_or_else(|| SpawnError::NotFound(name.to_owned()))
    }
}
