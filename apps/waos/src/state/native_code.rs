//! What the deck's dialogs read of how apps' native code runs here: whether this install signs
//! apps' code, as a development install AltStore or SideStore made does, and the certificate that
//! signs it now, which the iOS shell keeps (`os::ios::signing`); which of those stores can hand
//! a certificate over; and a certificate one handed that was refused, with why.
//!
//! The invariants: a store's callback is taken here before anything logs it, since it carries
//! the certificate and its password; and the certificate's name follows the shell's, whoever
//! changed it, the store's callback or the system refusing a signature.

use std::sync::Arc;

use waft::{App, Context, Entity};

use crate::logic::certificate_link::{self, Store};
use crate::os::SigningCertificate;

/// How apps' native code runs here, for the deck's dialogs.
pub(crate) struct NativeCode {
    /// The certificate that signs apps' code, where this install signs it.
    certificate: Option<Arc<SigningCertificate>>,
    /// The name of the one that signs now.
    certificate_name: Option<String>,
    /// The stores installed that can hand a certificate over.
    stores: Vec<Store>,
    /// Why the certificate a store handed last was not kept.
    refused: Option<String>,
}

impl NativeCode {
    /// How native code runs here, signed by `certificate` where this install signs, following
    /// its changes from now on.
    pub(crate) fn follow(
        app: &mut App,
        certificate: Option<Arc<SigningCertificate>>,
    ) -> Entity<NativeCode> {
        let stores = installed_stores(app);
        let names = certificate.as_ref().map(|certificate| certificate.watch());
        let native_code = app.new_entity(|_| NativeCode {
            certificate_name: names.as_ref().and_then(|names| names.borrow().clone()),
            certificate,
            stores,
            refused: None,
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

    /// Whether this install signs apps' code.
    pub(crate) fn signs(&self) -> bool {
        self.certificate.is_some()
    }

    /// The name of the certificate that signs apps' code now.
    pub(crate) fn certificate_name(&self) -> Option<&str> {
        self.certificate_name.as_deref()
    }

    /// The stores installed that can hand a certificate over.
    pub(crate) fn stores(&self) -> &[Store] {
        &self.stores
    }

    /// Why the certificate a store handed last was not kept, until the user dismisses it.
    pub(crate) fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// The user dismissed why the certificate was not kept.
    pub(crate) fn dismiss_refusal(&mut self, cx: &mut Context<NativeCode>) {
        self.refused = None;
        cx.notify();
    }

    /// Asks `store` for its certificate, which it hands back through WaOS's callback.
    pub(crate) fn ask(store: Store, app: &mut App) {
        let platform = app.platform();
        let Some(opener) = platform.opener() else {
            return;
        };
        tracing::info!(store = store.name(), "asking the store for its certificate");
        let opening = opener.open_link(&store.export_link());
        // A dropped task still runs to its end.
        drop(app.spawn(async move |_| {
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

    fn certificate_named(&mut self, name: Option<String>, cx: &mut Context<NativeCode>) {
        self.certificate_name = name;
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
