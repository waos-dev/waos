//! The iOS shell's signing of apps' code: whether this install of WaOS may sign code, which its
//! own provisioning profile says (`logic::signed_library::provisioning`); the user's developer
//! certificate, which a store that sideloads apps exports and the shell keeps in WaOS's
//! Keychain ([`SigningCertificate`]); and the engine's signed code ([`LibrarySigner`]), which
//! signs each library with the certificate current then, as WaOS's own bundle id.
//!
//! The invariants: a certificate is kept only once its team is WaOS's own, since the system
//! refuses a library of another team; and a library the system refuses is signed again with the
//! current certificate, or, refused again, the certificate is forgotten; either way without one,
//! signing answers `CodeError::NoCertificate`, so the user is asked for another.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result};
use security_framework::passwords;
use tokio::sync::watch;
use waos_engine::{CodeError, SignedCode};

use crate::logic::native_code::CertificateShown;
use crate::logic::signed_library::{
    HEADER_SIZE, SigningIdentity, code_in, provisioning, signature_in, signed_library,
};
use crate::os::signed_libraries::{self, SignatureRefused};

/// Where the Keychain keeps the certificate's `.p12` and its password.
const KEYCHAIN_SERVICE: &str = "dev.waos.app.signing-certificate";
const P12: &str = "p12";
const PASSWORD: &str = "password";

/// The user's developer certificate, which signs apps' code on this install, and what this
/// install signs as.
pub(crate) struct SigningCertificate {
    /// WaOS's bundle id, which a library is signed as.
    bundle_id: String,
    /// WaOS's team, which a certificate must be of.
    team: String,
    current: Mutex<Option<Arc<SigningIdentity>>>,
    /// The current certificate as WaOS shows it, none while there is none.
    changes: watch::Sender<Option<CertificateShown>>,
}

/// Why a certificate is not kept.
#[derive(Debug)]
pub(crate) enum CertificateRefused {
    /// It is another team's than WaOS's, which the system would refuse.
    OtherTeam { certificate: String, waos: String },
    /// It cannot be read, or the Keychain refuses it.
    Unreadable(String),
}

impl std::fmt::Display for CertificateRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CertificateRefused::OtherTeam { certificate, waos } => write!(
                f,
                "The certificate is team {certificate}'s, and WaOS was installed by team {waos}: \
                 export the certificate of the store that installed WaOS."
            ),
            CertificateRefused::Unreadable(why) => {
                write!(f, "The certificate can't be used: {why}.")
            }
        }
    }
}

impl SigningCertificate {
    /// The certificate of this install, where it may sign code: a development install, as a
    /// store that sideloads apps makes; with the certificate the Keychain keeps, if any.
    pub(crate) fn of_this_install() -> Option<Arc<SigningCertificate>> {
        let bundle = std::env::current_exe().ok()?.parent()?.to_owned();
        let team = provisioning::development_team(
            &fs::read(bundle.join("embedded.mobileprovision")).ok()?,
        )?;
        let bundle_id = bundle_id(&bundle)?;
        let kept = kept_identity().filter(|identity| identity.team == team);
        tracing::info!(%team, %bundle_id, certificate = ?kept.as_ref().map(|identity| &identity.common_name), "this install signs apps' code");
        let (changes, _) = watch::channel(kept.as_ref().map(shown));
        Some(Arc::new(SigningCertificate {
            bundle_id,
            team,
            current: Mutex::new(kept.map(Arc::new)),
            changes,
        }))
    }

    /// The certificate that signs now.
    pub(crate) fn identity(&self) -> Option<Arc<SigningIdentity>> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The current certificate as WaOS shows it, none while there is none, and each change of it.
    pub(crate) fn watch(&self) -> watch::Receiver<Option<CertificateShown>> {
        self.changes.subscribe()
    }

    /// Keeps the certificate in `p12`, opened with `password`, where it is WaOS's team's: in the
    /// Keychain, and as the one that signs from now on.
    pub(crate) fn take(&self, p12: &[u8], password: &str) -> Result<(), CertificateRefused> {
        let identity = SigningIdentity::from_p12(p12, password)
            .map_err(|error| CertificateRefused::Unreadable(error.to_string()))?;
        if identity.team != self.team {
            return Err(CertificateRefused::OtherTeam {
                certificate: identity.team,
                waos: self.team.clone(),
            });
        }
        passwords::set_generic_password(KEYCHAIN_SERVICE, P12, p12)
            .and_then(|()| {
                passwords::set_generic_password(KEYCHAIN_SERVICE, PASSWORD, password.as_bytes())
            })
            .map_err(|error| {
                CertificateRefused::Unreadable(format!("the Keychain refuses it: {error}"))
            })?;
        tracing::info!(team = %identity.team, name = %identity.common_name, "the certificate that signs apps' code");
        self.set(Some(Arc::new(identity)));
        Ok(())
    }

    /// Forgets the current certificate, which the system refused, so the user is asked again.
    fn forget(&self) {
        tracing::warn!("the system refuses the certificate's signature; it is forgotten");
        let _ = passwords::delete_generic_password(KEYCHAIN_SERVICE, P12);
        let _ = passwords::delete_generic_password(KEYCHAIN_SERVICE, PASSWORD);
        self.set(None);
    }

    fn set(&self, identity: Option<Arc<SigningIdentity>>) {
        let shown = identity.as_deref().map(shown);
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = identity;
        self.changes.send_replace(shown);
    }
}

/// `identity` as WaOS shows it.
fn shown(identity: &SigningIdentity) -> CertificateShown {
    CertificateShown {
        name: identity.common_name.clone(),
        team: identity.team.clone(),
    }
}

/// The certificate the Keychain keeps, where it can be read.
fn kept_identity() -> Option<SigningIdentity> {
    let p12 = passwords::get_generic_password(KEYCHAIN_SERVICE, P12).ok()?;
    let password =
        String::from_utf8(passwords::get_generic_password(KEYCHAIN_SERVICE, PASSWORD).ok()?)
            .ok()?;
    SigningIdentity::from_p12(&p12, &password)
        .inspect_err(|error| tracing::warn!("the kept certificate cannot be read: {error}"))
        .ok()
}

/// The bundle id in the `Info.plist` of the bundle at `bundle`.
fn bundle_id(bundle: &Path) -> Option<String> {
    let info = plist::Value::from_file(bundle.join("Info.plist")).ok()?;
    Some(
        info.as_dictionary()?
            .get("CFBundleIdentifier")?
            .as_string()?
            .to_owned(),
    )
}

/// The engine's signed code: libraries signed with the current certificate, checked and loaded
/// as the system loads them.
pub(crate) struct LibrarySigner {
    pub(crate) certificate: Arc<SigningCertificate>,
}

impl LibrarySigner {
    /// `code` in a library signed with the current certificate, at `file`.
    fn sign(&self, code: &[u8], file: &Path) -> Result<(), CodeError> {
        let identity = self
            .certificate
            .identity()
            .ok_or(CodeError::NoCertificate)?;
        let library = signed_library(code, &identity, &self.certificate.bundle_id)?;
        let written = File::create(file).and_then(|mut written| {
            written
                .write_all(&library)
                .and_then(|()| written.sync_all())
        });
        Ok(written.map_err(anyhow::Error::from)?)
    }

    /// Signs the library at `file` again with the current certificate, in a file beside it that
    /// replaces it.
    fn sign_again(&self, file: &Path) -> Result<(), CodeError> {
        let library = fs::read(file).map_err(anyhow::Error::from)?;
        let code = code_in(&library).context("the library holds no code")?;
        let mut again = PathBuf::from(file);
        again.as_mut_os_string().push(".again");
        self.sign(code, &again)?;
        Ok(fs::rename(&again, file).map_err(anyhow::Error::from)?)
    }
}

impl SignedCode for LibrarySigner {
    fn write(&self, code: &[u8], file: &Path) -> Result<(), CodeError> {
        self.sign(code, file)
    }

    fn open(&self, file: &Path) -> Result<&'static [u8], CodeError> {
        if let Err(refused) = check(file) {
            tracing::warn!(file = %file.display(), "{refused}; signing it again");
            self.sign_again(file)?;
            if let Err(refused) = check(file) {
                tracing::warn!(file = %file.display(), "{refused}, signed again");
                self.certificate.forget();
                return Err(CodeError::NoCertificate);
            }
        }
        Ok(signed_libraries::open(file)?)
    }
}

/// Checks the signature of the library at `file` as the system will.
fn check(file: &Path) -> Result<(), SignatureRefused> {
    let mut header = vec![0; HEADER_SIZE];
    File::open(file)
        .and_then(|mut opened| opened.read_exact(&mut header))
        .map_err(|error| SignatureRefused(error.to_string()))?;
    let signature =
        signature_in(&header).ok_or_else(|| SignatureRefused("no signature".to_owned()))?;
    signed_libraries::check(file, signature)
}
