//! Runner-agnostic system environment capability (`waos-cap-system`), bound at `/svc/system`.
//!
//! Exposes host operating system, light/dark appearance (`Brightness`), user locales, and IANA
//! time zone with coalescing change notifications via `WatchStream` and live revocation via
//! `RevokeToken`.

use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::watch;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken, WatchStream};

/// Permission capability identifier for reading host system preferences (`/svc/system`).
pub const CAP_SYSTEM: &str = "system";

/// Host operating system family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatingSystem {
    Android,
    Fuchsia,
    Ios,
    Linux,
    Macos,
    Windows,
    Other,
}

impl OperatingSystem {
    /// Returns the operating system this binary was compiled for.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "android") {
            Self::Android
        } else if cfg!(target_os = "ios") {
            Self::Ios
        } else if cfg!(target_os = "fuchsia") {
            Self::Fuchsia
        } else {
            Self::Other
        }
    }
}

/// System light or dark appearance preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Brightness {
    #[default]
    Light,
    Dark,
}

/// BCP 47 locale subtags (e.g. `en`, `zh-Hant-TW`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locale {
    pub language: String,
    pub script: Option<String>,
    pub region: Option<String>,
}

/// Underlying system-preferences implementation (host OS or `SimulatedSystem`).
pub trait SystemInfo: Send + Sync + 'static {
    fn os(&self) -> OperatingSystem;
    fn brightness(&self) -> Brightness;
    fn locales(&self) -> Vec<Locale>;
    fn time_zone(&self) -> Option<String>;
    /// Subscribes to subsequent changes in brightness, locales, or time zone.
    fn subscribe_changes(&self) -> watch::Receiver<u64>;
}

/// Live-revocable capability handle to `SystemInfo`, bound at `/svc/system`.
#[derive(Clone)]
pub struct SystemHandle {
    inner: Arc<dyn SystemInfo>,
    revoke: RevokeToken,
}

impl SystemHandle {
    pub fn new(inner: Arc<dyn SystemInfo>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    fn check_live(&self) -> Result<(), SystemError> {
        if self.revoke.is_revoked() {
            Err(SystemError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn os(&self) -> Result<OperatingSystem, SystemError> {
        self.check_live()?;
        Ok(self.inner.os())
    }

    pub fn brightness(&self) -> Result<Brightness, SystemError> {
        self.check_live()?;
        Ok(self.inner.brightness())
    }

    pub fn locales(&self) -> Result<Vec<Locale>, SystemError> {
        self.check_live()?;
        Ok(self.inner.locales())
    }

    pub fn time_zone(&self) -> Result<Option<String>, SystemError> {
        self.check_live()?;
        Ok(self.inner.time_zone())
    }

    pub fn subscribe_changes(&self) -> Result<WatchStream, SystemError> {
        self.check_live()?;
        Ok(self.revoke.watch(self.inner.subscribe_changes()))
    }
}

/// `CapabilityProvider` that grants a `SystemInfo` capability at `/svc/system`.
pub struct SystemProvider {
    system: Arc<dyn SystemInfo>,
}

impl SystemProvider {
    pub fn new(system: Arc<dyn SystemInfo>) -> Self {
        Self { system }
    }
}

#[async_trait]
impl CapabilityProvider for SystemProvider {
    fn capability(&self) -> &str {
        CAP_SYSTEM
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(SystemHandle::new(self.system.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_SYSTEM), handle)
            .with_revoke(gate))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SystemError {
    Revoked,
}

impl fmt::Display for SystemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SystemError::Revoked => f.write_str("system capability revoked"),
        }
    }
}

impl std::error::Error for SystemError {}

struct SimulatedSystemState {
    os: OperatingSystem,
    brightness: Brightness,
    locales: Vec<Locale>,
    time_zone: Option<String>,
}

/// Deterministic in-memory `SystemInfo` for headless tests.
pub struct SimulatedSystem {
    state: Mutex<SimulatedSystemState>,
    tx: watch::Sender<u64>,
}

impl Default for SimulatedSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedSystem {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SimulatedSystemState {
                os: OperatingSystem::Macos,
                brightness: Brightness::Dark,
                locales: vec![Locale {
                    language: "en".to_owned(),
                    script: None,
                    region: Some("US".to_owned()),
                }],
                time_zone: Some("UTC".to_owned()),
            }),
            tx: watch::Sender::new(0),
        }
    }

    pub fn set_os(&self, os: OperatingSystem) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).os = os;
        self.tx.send_modify(|rev| *rev += 1);
    }

    pub fn set_brightness(&self, brightness: Brightness) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .brightness = brightness;
        self.tx.send_modify(|rev| *rev += 1);
    }

    pub fn set_locales(&self, locales: Vec<Locale>) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).locales = locales;
        self.tx.send_modify(|rev| *rev += 1);
    }

    pub fn set_time_zone(&self, time_zone: Option<String>) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .time_zone = time_zone;
        self.tx.send_modify(|rev| *rev += 1);
    }
}

impl SystemInfo for SimulatedSystem {
    fn os(&self) -> OperatingSystem {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).os
    }

    fn brightness(&self) -> Brightness {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .brightness
    }

    fn locales(&self) -> Vec<Locale> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .locales
            .clone()
    }

    fn time_zone(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .time_zone
            .clone()
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn simulated_system_notifies_changes_and_stops_on_revoke() {
        let sim = Arc::new(SimulatedSystem::new());
        let gate = RevokeGate::new();
        let handle = SystemHandle::new(sim.clone(), gate.token());

        let mut changes = handle.subscribe_changes().unwrap();
        assert_eq!(handle.os().unwrap(), OperatingSystem::Macos);
        assert_eq!(handle.brightness().unwrap(), Brightness::Dark);
        assert_eq!(handle.time_zone().unwrap().as_deref(), Some("UTC"));

        sim.set_brightness(Brightness::Light);
        sim.set_time_zone(Some("Asia/Shanghai".to_owned()));
        assert_eq!(changes.next().await, Some(()));
        assert_eq!(handle.brightness().unwrap(), Brightness::Light);
        assert_eq!(
            handle.time_zone().unwrap().as_deref(),
            Some("Asia/Shanghai")
        );

        let waiter = tokio::spawn(async move { changes.next().await });
        tokio::task::yield_now().await;
        gate.revoke();

        assert_eq!(waiter.await.unwrap(), None);
        assert_eq!(handle.brightness(), Err(SystemError::Revoked));
    }
}
