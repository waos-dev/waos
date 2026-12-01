//! What WaOS does before it opens an app, by how this install runs apps' code: natively as the
//! system makes code executable, on a desktop or Android; natively from libraries signed with the
//! user's certificate, on an iPhone or iPad a store that sideloads apps installed; or interpreted,
//! where the install cannot sign, from AltStore PAL or the App Store. A sideloaded WaOS gets its
//! certificate before anything else, as LiveContainer's setup does, so an app opens once there is
//! one; without one, WaOS asks for it. An interpreted app runs many times slower, so it runs once
//! the user approved that.
//!
//! The invariant: there is one error for code that cannot be signed, [`NoCertificate`], whatever
//! took the certificate away (declined, revoked or removed), and an install or an open that meets
//! it asks for the certificate again ([`needs_certificate`]).

use waos::OpenError;
use waos::packages::InstallError;

/// Why apps' code cannot be signed: there is no certificate to sign it with.
#[derive(Debug)]
pub(crate) struct NoCertificate;

impl std::fmt::Display for NoCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WaOS has no certificate to sign apps with")
    }
}

impl std::error::Error for NoCertificate {}

/// The certificate that signs apps' code, as WaOS shows it: its name and its team, WaOS's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CertificateShown {
    pub(crate) name: String,
    pub(crate) team: String,
}

/// How this install runs apps' code, as far as opening one is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeWay {
    /// Natively, as the system makes code executable.
    System,
    /// Natively, from libraries signed with the user's certificate, where there is one.
    Signed { certificate: bool },
    /// Interpreted, where the user approved that.
    Interpreted { approved: bool },
}

/// What WaOS does as the user opens an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BeforeOpening {
    Open,
    /// Ask for the user's certificate, which the app's code is signed with.
    AskForCertificate,
    /// Ask whether to run apps interpreted, which is slow.
    AskToRunInterpreted,
}

/// What WaOS does before it opens an app, run as `way` says.
pub(crate) fn before_opening(way: CodeWay) -> BeforeOpening {
    match way {
        CodeWay::System
        | CodeWay::Signed { certificate: true }
        | CodeWay::Interpreted { approved: true } => BeforeOpening::Open,
        CodeWay::Signed { certificate: false } => BeforeOpening::AskForCertificate,
        CodeWay::Interpreted { approved: false } => BeforeOpening::AskToRunInterpreted,
    }
}

/// Whether WaOS asks for the user's certificate as it starts, before the library: on a
/// sideloaded install that has none.
pub(crate) fn asks_for_certificate_at_start(way: CodeWay) -> bool {
    way == CodeWay::Signed { certificate: false }
}

/// Whether `error`, an open's or an install's, is that there is no certificate to sign the app's
/// code with.
pub(crate) fn needs_certificate(error: &anyhow::Error) -> bool {
    let cause = match (
        error.downcast_ref::<OpenError>(),
        error.downcast_ref::<InstallError>(),
    ) {
        (Some(OpenError::Failed(cause)), _) | (_, Some(InstallError::Compile(cause))) => cause,
        _ => error,
    };
    cause.chain().any(|cause| cause.is::<NoCertificate>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_opens_where_its_code_runs_without_asking() {
        for way in [
            CodeWay::System,
            CodeWay::Signed { certificate: true },
            CodeWay::Interpreted { approved: true },
        ] {
            assert_eq!(before_opening(way), BeforeOpening::Open, "{way:?}");
        }
    }

    #[test]
    fn a_sideloaded_install_without_a_certificate_asks_for_it() {
        let way = CodeWay::Signed { certificate: false };

        assert_eq!(before_opening(way), BeforeOpening::AskForCertificate);
        assert!(asks_for_certificate_at_start(way));
    }

    #[test]
    fn an_install_that_interprets_asks_to_before_the_user_approved() {
        let way = CodeWay::Interpreted { approved: false };

        assert_eq!(before_opening(way), BeforeOpening::AskToRunInterpreted);
        assert!(!asks_for_certificate_at_start(way));
    }

    #[test]
    fn an_open_that_failed_for_no_certificate_needs_one() {
        let compile = anyhow::Error::new(NoCertificate).context("writing the code's library");
        let failed = anyhow::Error::new(OpenError::Failed(compile));

        assert!(needs_certificate(&failed));
    }

    #[test]
    fn an_install_that_failed_for_no_certificate_needs_one() {
        let compile = anyhow::Error::new(NoCertificate).context("compiling the app");
        let failed = anyhow::Error::new(InstallError::Compile(compile));

        assert!(needs_certificate(&failed));
    }

    #[test]
    fn another_failure_needs_none() {
        let failed = anyhow::Error::new(OpenError::Failed(anyhow::anyhow!("out of memory")));

        assert!(!needs_certificate(&failed));
    }
}
