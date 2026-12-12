//! Runner-agnostic dynamic permission brokerage (`waos-cap-permissions`).
//!
//! Zero Wasmtime dependency:
//! - `PermissionRequest`: string-keyed capability request with extensible key-value options.
//! - `Prompter`: pluggable approval UI or policy (CLI terminal, GUI dialog, allowlist, test stub).
//! - `CapabilityProvider`: produces a `(path, Object, Option<RevokeGate>)` `Grant` when approved.
//! - `PermissionBroker` / `DefaultPermissionBroker`: prompts, mints the capability, and binds it
//!   directly into the requesting `ProcessHandle`'s `Namespace`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_kernel::{HandleError, Object, ProcessHandle, RevokeGate};

/// Capability identifier for the permission broker service itself.
pub const CAP_PERMISSIONS_BROKER: &str = "permissions.broker";

/// A dynamic capability request identified by a namespaced string (e.g. `"packages.read"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequest {
    pub capability: String,
    pub reason: Option<String>,
    pub options: BTreeMap<String, String>,
}

impl PermissionRequest {
    pub fn new(capability: impl Into<String>) -> Self {
        Self {
            capability: capability.into(),
            reason: None,
            options: BTreeMap::new(),
        }
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn with_option(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.options.insert(key.into(), value.into());
        self
    }
}

/// User or policy decision for a `PermissionRequest`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}

/// Pluggable approval interface (CLI terminal prompt, GUI dialog, or static policy).
#[async_trait]
pub trait Prompter: Send + Sync + 'static {
    async fn prompt(&self, requester: &str, request: &PermissionRequest) -> Decision;
}

/// Approves every request unconditionally.
pub struct AlwaysAllow;

#[async_trait]
impl Prompter for AlwaysAllow {
    async fn prompt(&self, _requester: &str, _request: &PermissionRequest) -> Decision {
        Decision::Allow
    }
}

/// Denies every request unconditionally.
pub struct AlwaysDeny;

#[async_trait]
impl Prompter for AlwaysDeny {
    async fn prompt(&self, _requester: &str, _request: &PermissionRequest) -> Decision {
        Decision::Deny
    }
}

/// Pre-approves a set of capability names and delegates everything else to `fallback`.
pub struct AllowListPrompter {
    allowed: HashSet<String>,
    fallback: Arc<dyn Prompter>,
}

impl AllowListPrompter {
    pub fn new(
        allowed: impl IntoIterator<Item = impl Into<String>>,
        fallback: Arc<dyn Prompter>,
    ) -> Self {
        Self {
            allowed: allowed.into_iter().map(Into::into).collect(),
            fallback,
        }
    }
}

#[async_trait]
impl Prompter for AllowListPrompter {
    async fn prompt(&self, requester: &str, request: &PermissionRequest) -> Decision {
        if self.allowed.contains(&request.capability) {
            return Decision::Allow;
        }
        self.fallback.prompt(requester, request).await
    }
}

/// A granted capability ready to be bound into a process's `Namespace`.
/// Holds an ordered list of `(path, Object)` bindings installed atomically under an optional
/// `RevokeGate`; the first binding's path is returned to the requester.
#[derive(Default)]
pub struct Grant {
    pub bindings: Vec<(String, Object)>,
    pub revoke: Option<RevokeGate>,
}

impl Grant {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a `(path, object)` binding to this grant.
    pub fn bind(mut self, path: impl Into<String>, object: impl Into<Object>) -> Self {
        self.bindings.push((path.into(), object.into()));
        self
    }

    pub fn with_revoke(mut self, gate: RevokeGate) -> Self {
        self.revoke = Some(gate);
        self
    }
}

/// Mints a `Grant` for a specific capability name after approval.
#[async_trait]
pub trait CapabilityProvider: Send + Sync + 'static {
    /// Namespaced capability identifier handled by this provider (e.g. `"packages.read"`).
    fn capability(&self) -> &str;

    async fn grant(
        &self,
        requester: &str,
        request: &PermissionRequest,
    ) -> Result<Grant, PermissionError>;
}

/// Capability trait for authorizing and dynamically binding permissions.
#[async_trait]
pub trait PermissionBroker: Send + Sync + 'static {
    /// Prompts for approval, mints a `Grant`, and tracks any associated `RevokeGate`.
    /// Used both at startup (binding into `ProcessEnv`) and by `request` (binding at runtime).
    async fn authorize(
        &self,
        requester: &str,
        request: &PermissionRequest,
    ) -> Result<Grant, PermissionError>;

    /// Requests a capability dynamically for a running `process`. Authorizes against the process's
    /// unforgeable `identity()` (not the parent-chosen `name()`), binds every entry of the `Grant`
    /// into `process.namespace()`, and returns all bound paths.
    async fn request(
        &self,
        process: &ProcessHandle,
        request: &PermissionRequest,
    ) -> Result<Vec<String>, PermissionError> {
        let grant = self.authorize(process.identity(), request).await?;
        let mut paths = Vec::with_capacity(grant.bindings.len());
        for (path, obj) in grant.bindings {
            process
                .namespace()
                .bind(&path, obj)
                .map_err(PermissionError::Bind)?;
            paths.push(path);
        }
        Ok(paths)
    }
}

/// Default `PermissionBroker` backed by a `Prompter` and named `CapabilityProvider`s.
pub struct DefaultPermissionBroker {
    prompter: Arc<dyn Prompter>,
    providers: HashMap<String, Arc<dyn CapabilityProvider>>,
    gates: Mutex<HashMap<(String, String), Vec<RevokeGate>>>,
}

impl DefaultPermissionBroker {
    pub fn new(prompter: Arc<dyn Prompter>) -> Self {
        Self {
            prompter,
            providers: HashMap::new(),
            gates: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_provider(mut self, provider: Arc<dyn CapabilityProvider>) -> Self {
        self.register(provider);
        self
    }

    pub fn register(&mut self, provider: Arc<dyn CapabilityProvider>) {
        self.providers
            .insert(provider.capability().to_owned(), provider);
    }

    /// Mints a `Grant` directly from the registered `CapabilityProvider` without prompting,
    /// returning its `RevokeGate` to the caller (e.g. `AppSession` for per-app revocation).
    pub async fn mint(
        &self,
        requester: &str,
        request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let provider = self
            .providers
            .get(&request.capability)
            .ok_or_else(|| PermissionError::Unsupported(request.capability.clone()))?;
        provider.grant(requester, request).await
    }

    /// Live-revokes all dynamic grants of `capability` previously issued to `requester`.
    pub fn revoke_for(&self, requester: &str, capability: &str) -> bool {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(list) = gates.remove(&(requester.to_owned(), capability.to_owned())) else {
            return false;
        };
        for gate in &list {
            gate.revoke();
        }
        !list.is_empty()
    }

    /// Live-revokes all revocable capabilities previously granted by this broker.
    pub fn revoke_all(&self) {
        let gates = self
            .gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for gate in gates.values().flatten() {
            gate.revoke();
        }
    }
}

#[async_trait]
impl PermissionBroker for DefaultPermissionBroker {
    async fn authorize(
        &self,
        requester: &str,
        request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let provider = self
            .providers
            .get(&request.capability)
            .ok_or_else(|| PermissionError::Unsupported(request.capability.clone()))?;

        match self.prompter.prompt(requester, request).await {
            Decision::Allow => {}
            Decision::Deny => return Err(PermissionError::Denied(request.capability.clone())),
        }

        let mut grant = provider.grant(requester, request).await?;
        if let Some(gate) = grant.revoke.take() {
            self.gates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry((requester.to_owned(), request.capability.clone()))
                .or_default()
                .push(gate);
        }
        Ok(grant)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionError {
    Unsupported(String),
    Denied(String),
    Bind(HandleError),
    Other(String),
}

impl fmt::Display for PermissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PermissionError::Unsupported(cap) => write!(f, "unsupported capability: `{cap}`"),
            PermissionError::Denied(cap) => write!(f, "permission denied for `{cap}`"),
            PermissionError::Bind(err) => write!(f, "failed to bind capability: {err}"),
            PermissionError::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PermissionError {}

#[cfg(test)]
mod tests {
    use super::*;
    use waos_kernel::{Kernel, ProcessEnv};

    struct DummyProvider;

    #[async_trait]
    impl CapabilityProvider for DummyProvider {
        fn capability(&self) -> &str {
            "dummy.read"
        }

        async fn grant(
            &self,
            _requester: &str,
            _request: &PermissionRequest,
        ) -> Result<Grant, PermissionError> {
            Ok(Grant::new().bind("/svc/dummy", Arc::new(42u32)))
        }
    }

    #[tokio::test]
    async fn broker_denies_then_allows_and_binds_namespace() {
        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let proc = kernel
            .root_job()
            .create_process("tester", ProcessEnv::new())
            .unwrap();

        let deny_broker = DefaultPermissionBroker::new(Arc::new(AlwaysDeny))
            .with_provider(Arc::new(DummyProvider));
        let req = PermissionRequest::new("dummy.read").with_reason("unit test");

        assert_eq!(
            deny_broker.request(&proc, &req).await,
            Err(PermissionError::Denied("dummy.read".into()))
        );
        assert!(proc.namespace().get::<u32>("/svc/dummy").is_none());

        let allow_broker = DefaultPermissionBroker::new(Arc::new(AlwaysAllow))
            .with_provider(Arc::new(DummyProvider));
        let paths = allow_broker.request(&proc, &req).await.unwrap();
        assert_eq!(paths, vec!["/svc/dummy"]);
        assert_eq!(*proc.namespace().get::<u32>("/svc/dummy").unwrap(), 42);
    }

    #[tokio::test]
    async fn broker_identifies_process_by_unforgeable_identity_not_name() {
        struct RecordingPrompter(Arc<Mutex<Vec<String>>>);

        #[async_trait]
        impl Prompter for RecordingPrompter {
            async fn prompt(&self, requester: &str, _request: &PermissionRequest) -> Decision {
                self.0.lock().unwrap().push(requester.to_owned());
                Decision::Allow
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let broker = DefaultPermissionBroker::new(Arc::new(RecordingPrompter(seen.clone())))
            .with_provider(Arc::new(DummyProvider));

        let kernel = Kernel::new(tokio::runtime::Handle::current());
        let proc = kernel
            .root_job()
            .create_process(
                "waos.app/zed",
                ProcessEnv::new().with_identity("example.com/evil"),
            )
            .unwrap();

        broker
            .request(&proc, &PermissionRequest::new("dummy.read"))
            .await
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), vec!["example.com/evil".to_owned()]);
    }
}
