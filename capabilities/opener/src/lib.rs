//! Runner-agnostic external link and file opener capability (`waos-cap-opener`).
//!
//! Mirrors Waft's `Opener` capability: opening external links in the system handler, opening
//! guest-accessible host files in their default app, and revealing files in the system file
//! manager. All calls are gated by a live-revocable [`OpenerHandle`] bound at `/svc/opener`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};

/// Permission capability identifier bound at `/svc/opener`.
pub const CAP_OPENER: &str = "opener";

/// Why an open or reveal request failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenerError {
    /// Permission was not granted or was revoked, or the target is forbidden (e.g. `file:` URL or
    /// path outside the process namespace).
    Denied,
    /// No app on this system handles the link or file.
    NoApp,
    /// Host platform does not support this operation (or the file has no host backing).
    Unsupported,
    /// System failed to open or reveal the target.
    Failed(String),
}

impl fmt::Display for OpenerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenerError::Denied => f.write_str("opener access denied"),
            OpenerError::NoApp => f.write_str("no app handles this link or file"),
            OpenerError::Unsupported => f.write_str("opener unsupported"),
            OpenerError::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for OpenerError {}

/// Underlying host opener implementation (Waft `Opener` or [`SimulatedOpener`]).
#[async_trait]
pub trait Opener: Send + Sync + 'static {
    async fn open_link(&self, url: &str) -> Result<(), OpenerError>;
    async fn open_file(&self, host_path: &Path) -> Result<(), OpenerError>;
    async fn reveal_file(&self, host_path: &Path) -> Result<(), OpenerError>;
    async fn can_open_link(&self, url: &str) -> Option<bool>;
}

/// Live-revocable capability handle bound at `/svc/opener`.
#[derive(Clone)]
pub struct OpenerHandle {
    inner: Arc<dyn Opener>,
    revoke: RevokeToken,
}

impl OpenerHandle {
    pub fn new(inner: Arc<dyn Opener>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    fn check_live(&self) -> Result<(), OpenerError> {
        if self.revoke.is_revoked() {
            Err(OpenerError::Denied)
        } else {
            Ok(())
        }
    }

    /// Opens an external link (`file:` URLs are rejected so guests cannot bypass the filesystem
    /// namespace; use `open_file` / `reveal_file` for mounted guest paths).
    pub async fn open_link(&self, url: &str) -> Result<(), OpenerError> {
        self.check_live()?;
        if is_file_scheme(url) {
            return Err(OpenerError::Denied);
        }
        self.inner.open_link(url).await
    }

    pub async fn open_file(&self, host_path: &Path) -> Result<(), OpenerError> {
        self.check_live()?;
        self.inner.open_file(host_path).await
    }

    pub async fn reveal_file(&self, host_path: &Path) -> Result<(), OpenerError> {
        self.check_live()?;
        self.inner.reveal_file(host_path).await
    }

    pub async fn can_open_link(&self, url: &str) -> Option<bool> {
        if self.revoke.is_revoked() || is_file_scheme(url) {
            return Some(false);
        }
        self.inner.can_open_link(url).await
    }
}

fn is_file_scheme(url: &str) -> bool {
    let trimmed = url.trim_start();
    trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
}

/// `CapabilityProvider` granting opener access at `/svc/opener`.
pub struct OpenerProvider {
    opener: Arc<dyn Opener>,
}

impl OpenerProvider {
    pub fn new(opener: Arc<dyn Opener>) -> Self {
        Self { opener }
    }
}

#[async_trait]
impl CapabilityProvider for OpenerProvider {
    fn capability(&self) -> &str {
        CAP_OPENER
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(OpenerHandle::new(self.opener.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_OPENER), handle)
            .with_revoke(gate))
    }
}

/// Recorded calls for tests using [`SimulatedOpener`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenerCall {
    OpenLink(String),
    OpenFile(PathBuf),
    RevealFile(PathBuf),
}

/// In-memory test double recording all open/reveal invocations.
#[derive(Default)]
pub struct SimulatedOpener {
    calls: Mutex<Vec<OpenerCall>>,
}

impl SimulatedOpener {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<OpenerCall> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

#[async_trait]
impl Opener for SimulatedOpener {
    async fn open_link(&self, url: &str) -> Result<(), OpenerError> {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(OpenerCall::OpenLink(url.to_owned()));
        Ok(())
    }

    async fn open_file(&self, host_path: &Path) -> Result<(), OpenerError> {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(OpenerCall::OpenFile(host_path.to_path_buf()));
        Ok(())
    }

    async fn reveal_file(&self, host_path: &Path) -> Result<(), OpenerError> {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(OpenerCall::RevealFile(host_path.to_path_buf()));
        Ok(())
    }

    async fn can_open_link(&self, _url: &str) -> Option<bool> {
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn opener_handle_blocks_file_urls_and_enforces_revocation() {
        let sim = Arc::new(SimulatedOpener::new());
        let gate = RevokeGate::new();
        let handle = OpenerHandle::new(sim.clone(), gate.token());

        assert_eq!(
            handle.open_link("file:///etc/passwd").await,
            Err(OpenerError::Denied)
        );
        assert_eq!(
            handle.can_open_link("FILE:///etc/passwd").await,
            Some(false)
        );

        handle.open_link("https://example.com").await.unwrap();
        assert_eq!(
            sim.calls(),
            vec![OpenerCall::OpenLink("https://example.com".to_owned())]
        );

        gate.revoke();
        assert_eq!(
            handle.open_link("https://example.com").await,
            Err(OpenerError::Denied)
        );
        assert_eq!(
            handle.can_open_link("https://example.com").await,
            Some(false)
        );
    }
}
