//! How apps' native code runs here, for the library and the deck's dialogs: whether this install
//! signs apps' code, as a development install AltStore or SideStore made does, and the certificate
//! that signs it now, which the iOS shell keeps (`os::ios::signing`), or interprets it, as an
//! install from AltStore PAL or the App Store does; which stores can hand a certificate over; and
//! what WaOS asks of the certificate now: at start, before the library, where a sideloaded install
//! has none (`logic::native_code`), and again once an install or an open needs one.
//!
//! The invariants: a store's callback is taken here before anything logs it, since it carries
//! the certificate and its password; and the certificate's name follows the shell's, whoever
//! changed it, the store's callback or the system refusing a signature.

use std::sync::Arc;

use waft::{App, Context, Entity};

use crate::logic::certificate_link::{self, Store};
use crate::logic::native_code::{CertificateShown, CodeWay, asks_for_certificate_at_start};
use crate::os::SigningCertificate;

/// How apps' native code runs here.
pub(crate) struct NativeCode {
    /// The certificate that signs apps' code, where this install signs it.
    certificate: Option<Arc<SigningCertificate>>,
    /// The one that signs now.
    shown: Option<CertificateShown>,
    /// Whether this install interprets apps' code.
    interprets: bool,
    /// The stores installed that can hand a certificate over.
    stores: Vec<Store>,
    /// What WaOS asks of the certificate now.
    asking: Option<CertificateAsked>,
    /// Why the certificate a store handed last was not kept.
    refused: Option<String>,
}

/// Why WaOS asks for the user's certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CertificateAsked {
    /// WaOS starts without one, as its setup.
    AtStart,
    /// An install or an open needed one.
    Needed,
}

impl NativeCode {
    /// How native code runs here, signed by `certificate` where this install signs, or
    /// interpreted where `interprets`, following the certificate's changes from now on.
    pub(crate) fn follow(
        app: &mut App,
        certificate: Option<Arc<SigningCertificate>>,
        interprets: bool,
    ) -> Entity<NativeCode> {
        let stores = installed_stores(app);
        let names = certificate.as_ref().map(|certificate| certificate.watch());
        let shown = names.as_ref().and_then(|names| names.borrow().clone());
        let native_code = app.new_entity(|_| {
            let mut native_code = NativeCode {
                shown,
                certificate,
                interprets,
                stores,
                asking: None,
                refused: None,
            };
            if asks_for_certificate_at_start(native_code.way(false)) {
                native_code.asking = Some(CertificateAsked::AtStart);
            }
            native_code
        });
        if let Some(mut names) = names {
            let following = native_code.clone();
            app.spawn(async move |cx| {
                while names.changed().await.is_ok() {
                    let name = names.borrow_and_update().clone();
                    cx.update(|app| {
                        following.update(app, |native_code, cx| {
                            native_code.certificate_named(name, cx)
                        });
                    });
                }
            });
        }
        native_code
    }

    /// How this install runs apps' code, the user having `approved_interpreted` code or not.
    pub(crate) fn way(&self, approved_interpreted: bool) -> CodeWay {
        if self.certificate.is_some() {
            CodeWay::Signed {
                certificate: self.shown.is_some(),
            }
        } else if self.interprets {
            CodeWay::Interpreted {
                approved: approved_interpreted,
            }
        } else {
            CodeWay::System
        }
    }

    /// Whether this install interprets apps' code.
    pub(crate) fn interprets(&self) -> bool {
        self.interprets
    }

    /// The certificate that signs apps' code now, where this install signs it: none outside,
    /// and inside none while there is none.
    pub(crate) fn certificate(&self) -> Option<Option<&CertificateShown>> {
        self.certificate.is_some().then_some(self.shown.as_ref())
    }

    /// The stores installed that can hand a certificate over.
    pub(crate) fn stores(&self) -> &[Store] {
        &self.stores
    }

    /// What WaOS asks of the certificate now.
    pub(crate) fn asking(&self) -> Option<CertificateAsked> {
        self.asking
    }

    /// Why the certificate a store handed last was not kept, until the user dismisses it.
    pub(crate) fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// An install or an open needed the certificate, which there is none of: WaOS asks for it.
    pub(crate) fn certificate_needed(&mut self, cx: &mut Context<NativeCode>) {
        self.asking = Some(CertificateAsked::Needed);
        cx.notify();
    }

    /// The user leaves the certificate for now, or dismisses why one was not kept.
    pub(crate) fn dismiss(&mut self, cx: &mut Context<NativeCode>) {
        self.asking = None;
        self.refused = None;
        cx.notify();
    }

    /// The user asks `store` for its certificate, which it hands back through WaOS's callback.
    pub(crate) fn ask(&mut self, store: Store, cx: &mut Context<NativeCode>) {
        self.asking = None;
        cx.notify();
        let platform = cx.platform();
        let Some(opener) = platform.opener() else {
            return;
        };
        tracing::info!(store = store.name(), "asking the store for its certificate");
        let opening = opener.open_link(&store.export_link());
        // A dropped task still runs to its end.
        drop(cx.spawn(async move |_| {
            if let Err(error) = opening.await {
                tracing::warn!(store = store.name(), %error, "the store cannot be asked");
            }
        }));
    }

    /// Takes the certificate in `link`, a store's callback, where this install signs.
    pub(crate) fn take(&mut self, link: &str, cx: &mut Context<NativeCode>) {
        let Some(certificate) = &self.certificate else {
            tracing::info!("a certificate was handed over, and this install signs nothing");
            return;
        };
        let taken = certificate_link::exported_certificate(link)
            .map_err(|why| format!("The certificate can't be used: {why}."))
            .and_then(|exported| {
                (certificate.take(&exported.p12, &exported.password))
                    .map_err(|refused| refused.to_string())
            });
        if let Err(why) = taken {
            tracing::warn!("the certificate handed over is not kept: {why}");
            self.refused = Some(why);
            cx.notify();
        }
    }

    fn certificate_named(&mut self, shown: Option<CertificateShown>, cx: &mut Context<NativeCode>) {
        self.shown = shown;
        if self.shown.is_some() {
            self.asking = None;
        }
        cx.notify();
    }
}

/// The stores that can hand a certificate over and are installed, as far as the system says;
/// every store where it does not say.
fn installed_stores(app: &App) -> Vec<Store> {
    let platform = app.platform();
    let Some(opener) = platform.opener() else {
        return Vec::new();
    };
    (Store::ALL.into_iter())
        .filter(|store| opener.can_open_link(&format!("{}://", store.scheme())) != Some(false))
        .collect()
}
