//! Reactive state for iOS on-device `.dylib` signing credentials and Native Execution sheet.

use std::sync::Arc;

use waft::Context;

use crate::logic::ios_signing::{
    IosSigningModel, SIDESTORE_CERT_EXPORT_URL, SigningStatus, parse_certificate_callback_url,
};
use crate::os::NativeSigningController;

/// Reactive store driving the iOS Native Execution status button and certificate import sheet.
pub struct IosSigningState {
    controller: Arc<dyn NativeSigningController>,
    model: IosSigningModel,
}

impl IosSigningState {
    pub fn new(controller: Arc<dyn NativeSigningController>) -> Self {
        let status = controller.status();
        Self {
            controller,
            model: IosSigningModel {
                status,
                sheet_open: false,
            },
        }
    }

    pub fn model(&self) -> IosSigningModel {
        self.model.clone()
    }

    pub fn open_sheet(&mut self, cx: &mut Context<Self>) {
        if !self.model.sheet_open {
            self.model.sheet_open = true;
            cx.notify();
        }
    }

    pub fn close_sheet(&mut self, cx: &mut Context<Self>) {
        if self.model.sheet_open {
            self.model.sheet_open = false;
            cx.notify();
        }
    }

    /// Launches SideStore / AltStore to export the user's signing certificate back to WaOS.
    pub fn request_from_sidestore(&mut self, cx: &mut Context<Self>) {
        let platform = cx.platform();
        let Some(opener) = platform.opener() else {
            self.model.status =
                SigningStatus::Error("URL opener unavailable on this platform".to_owned());
            cx.notify();
            return;
        };
        let fut = opener.open_link(SIDESTORE_CERT_EXPORT_URL);
        let weak = cx.weak_entity();
        cx.spawn(async move |app_cx| {
            if let Err(err) = fut.await {
                app_cx.update(|app| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(app, |state, cx| {
                            state.model.status = SigningStatus::Error(format!(
                                "Could not open SideStore / AltStore: {err:?}"
                            ));
                            cx.notify();
                        });
                    }
                });
            }
        });
    }

    /// Consumes a `waos://certificate?...` callback URL, returning `true` if handled.
    pub fn handle_callback_link(&mut self, link: &str, cx: &mut Context<Self>) -> bool {
        let Some(parsed) = parse_certificate_callback_url(link) else {
            return false;
        };
        match parsed.and_then(|cb| {
            self.controller
                .install_certificate(&cb.p12_bytes, &cb.password)
        }) {
            Ok(info) => {
                self.model.status = SigningStatus::Ready(info);
            }
            Err(err) => {
                tracing::warn!("failed to import iOS signing certificate: {err}");
                self.model.status = SigningStatus::Error(err);
                self.model.sheet_open = true;
            }
        }
        cx.notify();
        true
    }

    pub fn remove_certificate(&mut self, cx: &mut Context<Self>) {
        match self.controller.remove_certificate() {
            Ok(()) => {
                self.model.status = SigningStatus::NotConfigured;
            }
            Err(err) => {
                self.model.status = SigningStatus::Error(err);
            }
        }
        cx.notify();
    }
}
