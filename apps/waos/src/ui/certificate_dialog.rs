//! What WaOS says of the certificate that signs apps' code, as an alert over the deck
//! (`state::native_code`): as it starts without one, "Run apps at full speed", which asks the
//! store that installed WaOS for it; once an install or an open needed one, that there is none,
//! with the same choice; and a certificate a store handed that was not kept, with why. Each store
//! installed that can hand one over is a button, the first in bold; where none is, WaOS says
//! which to install.

use std::fmt;

use waft::{
    App, BuildContext, Entity, IntoWidget, Listener, PopScope, StatelessWidget, Text, WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction};

use crate::logic::certificate_link::Store;
use crate::state::native_code::{CertificateAsked, NativeCode};

/// The alert of what `native_code` says now of the certificate; none while it says nothing.
pub(crate) fn certificate_dialog(app: &App, native_code: &Entity<NativeCode>) -> Option<WidgetRef> {
    let said = said(native_code.read(app))?;
    Some(
        CertificateDialog {
            said,
            native_code: native_code.clone(),
        }
        .into_widget(),
    )
}

/// What the alert says, and the stores it offers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CertificateSaid {
    pub(crate) title: &'static str,
    pub(crate) message: String,
    pub(crate) stores: Vec<Store>,
}

/// What `native_code` says of the certificate now: why one was not kept, first, or why WaOS asks
/// for one.
pub(crate) fn said(native_code: &NativeCode) -> Option<CertificateSaid> {
    if let Some(refused) = native_code.refused() {
        return Some(CertificateSaid {
            title: "Certificate not used",
            message: refused.to_owned(),
            stores: Vec::new(),
        });
    }
    let stores = native_code.stores().to_vec();
    let from = from_stores(&stores);
    let (title, message) = match native_code.asking()? {
        CertificateAsked::AtStart => (
            "Run apps at full speed",
            format!("WaOS signs apps with your developer certificate. {from}"),
        ),
        CertificateAsked::Needed => (
            "No certificate",
            format!("WaOS has no certificate to sign apps with. {from}"),
        ),
    };
    Some(CertificateSaid {
        title,
        message,
        stores,
    })
}

/// Where the user gets the certificate from: the stores installed, or which to install.
fn from_stores(stores: &[Store]) -> String {
    match stores {
        [] => "Install AltStore or SideStore, the store that installed WaOS, and get it there."
            .to_owned(),
        [store] => format!("Get it from {}, which installed WaOS.", store.name()),
        _ => "Get it from the store that installed WaOS.".to_owned(),
    }
}

struct CertificateDialog {
    said: CertificateSaid,
    native_code: Entity<NativeCode>,
}

impl fmt::Debug for CertificateDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateDialog")
            .field("said", &self.said)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for CertificateDialog {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let mut actions: Vec<WidgetRef> = (self.said.stores.iter().enumerate())
            .map(|(index, store)| {
                let (native_code, store) = (self.native_code.clone(), *store);
                CupertinoDialogAction::new(Text::new(format!("Get from {}", store.name())))
                    .on_pressed(Listener::new(move |app| {
                        native_code.update(app, |native_code, cx| native_code.ask(store, cx));
                    }))
                    .is_default_action(index == 0)
                    .into_widget()
            })
            .collect();
        let native_code = self.native_code.clone();
        let dismiss = if self.said.stores.is_empty() {
            "OK"
        } else {
            "Not Now"
        };
        actions.push(
            CupertinoDialogAction::new(Text::new(dismiss))
                .on_pressed(Listener::new(move |app| {
                    native_code.update(app, |native_code, cx| native_code.dismiss(cx));
                }))
                .into_widget(),
        );
        let alert = CupertinoAlertDialog::new()
            .title(Text::new(self.said.title))
            .content(Text::new(self.said.message.clone()))
            .actions(actions);
        PopScope::new(alert).can_pop(false).into_widget()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_store_installed_is_named() {
        assert_eq!(
            from_stores(&[Store::AltStore]),
            "Get it from AltStore, which installed WaOS."
        );
    }

    #[test]
    fn with_no_store_installed_wa_os_says_which_to_install() {
        assert!(from_stores(&[]).starts_with("Install AltStore or SideStore"));
    }
}
