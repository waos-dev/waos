//! How this system's apps' code runs, decided once as WaOS starts and handed to the engine
//! (`waos_engine::CodeExecution`): native code the system makes executable, on every system but
//! iOS. iOS runs native code only from a signed library, so there an install that may sign code,
//! a development install as AltStore and SideStore make, runs apps' native code from libraries
//! signed with the user's certificate (`ios::signing`), and any other, from AltStore PAL or the App
//! Store, interprets them. The simulator interprets them too, held to an iPhone's rule.
//!
//! The invariant: the install decides the way code runs, never the certificate, which may come
//! and go while WaOS runs; signing reads the one current at each library.

#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) use super::ios::SigningCertificate;
use std::sync::Arc;

use waos_engine::CodeExecution;

/// The user's certificate that signs apps' code, where this install may sign it.
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) fn signing_certificate() -> Option<Arc<SigningCertificate>> {
    SigningCertificate::of_this_install()
}

/// An iPhone or iPad: native code in a small address space from libraries `certificate` signs,
/// where this install may sign; interpreted otherwise. WaOS logs the memory iOS lets it allocate,
/// which its increased memory limit raises.
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) fn code_execution(certificate: Option<&Arc<SigningCertificate>>) -> CodeExecution {
    use waos_engine::AddressSpace;

    use super::ios::LibrarySigner;

    tracing::info!(
        "iOS lets WaOS allocate {:.1} GB more",
        super::ios::available_memory() as f64 / f64::from(1 << 30)
    );
    match certificate {
        Some(certificate) => CodeExecution::Native {
            address_space: AddressSpace::Small,
            signed: Some(Arc::new(LibrarySigner {
                certificate: Arc::clone(certificate),
            })),
        },
        None => CodeExecution::Interpreted,
    }
}

/// A certificate that signs apps' code, which no system but iOS has.
#[cfg(not(all(target_os = "ios", not(target_abi = "sim"))))]
pub(crate) enum SigningCertificate {}

#[cfg(not(all(target_os = "ios", not(target_abi = "sim"))))]
impl SigningCertificate {
    pub(crate) fn watch(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<crate::logic::native_code::CertificateShown>> {
        match *self {}
    }

    pub(crate) fn take(&self, _p12: &[u8], _password: &str) -> Result<(), String> {
        match *self {}
    }
}

/// None: only iOS signs apps' code.
#[cfg(not(all(target_os = "ios", not(target_abi = "sim"))))]
pub(crate) fn signing_certificate() -> Option<Arc<SigningCertificate>> {
    None
}

/// iOS's simulator: interpreted, as an iPhone that may not sign code.
#[cfg(all(target_os = "ios", target_abi = "sim"))]
pub(crate) fn code_execution(_certificate: Option<&Arc<SigningCertificate>>) -> CodeExecution {
    CodeExecution::Interpreted
}

/// A desktop's or Android's: native code the system makes executable, in a large address space.
#[cfg(not(target_os = "ios"))]
pub(crate) fn code_execution(_certificate: Option<&Arc<SigningCertificate>>) -> CodeExecution {
    CodeExecution::default()
}
