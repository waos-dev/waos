//! Permission confirmation dialog built on the unified [`WaosAlert`] primitive.
//!
//! Renders as a standalone macOS TCC card window on Desktop (`DesktopWindow`) and as an in-window
//! native iOS `CupertinoAlertDialog` modal overlay on Phone/Tablet (`ModalOverlay`).

use std::fmt;
use std::sync::Arc;

use waft::{App, BuildContext, IntoWidget, Listener, StatelessWidget, WidgetRef};
use waft_embedder::WindowRef;

use crate::host::PermissionPromptModel;
use crate::ui::components::{
    AlertAction, AlertPresentation, WaosAlert, WaosTheme, app_icon_squircle,
};

/// How [`PermissionDialog`] is hosted: standalone borderless desktop alert window vs. in-window
/// mobile/tablet modal overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionPresentation {
    /// Standalone OS alert window on desktop (macOS TCC style: icon + title + capability + pills).
    DesktopWindow,
    /// In-window modal overlay on phone/tablet (native iOS `CupertinoAlertDialog`).
    #[default]
    ModalOverlay,
}

/// Pure stateless permission prompt view driven by [`PermissionPromptModel`] and two callbacks.
pub struct PermissionDialog {
    pub model: PermissionPromptModel,
    pub icon_bytes: Option<Arc<[u8]>>,
    pub presentation: PermissionPresentation,
    /// Native window handle when rendered as a standalone desktop alert (allows dragging).
    pub window: Option<WindowRef>,
    pub on_allow: Listener,
    pub on_deny: Listener,
}

impl fmt::Debug for PermissionDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermissionDialog")
            .field("model", &self.model)
            .field("presentation", &self.presentation)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for PermissionDialog {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let reason = self.model.reason.clone().unwrap_or_else(|| {
            "This app is requesting an additional system capability.".to_owned()
        });

        let (title, icon, presentation) = match self.presentation {
            PermissionPresentation::DesktopWindow => (
                format!("“{}” would like access", self.model.requester),
                Some(app_icon_squircle(
                    &self.model.requester,
                    &self.model.requester,
                    self.icon_bytes.clone(),
                    52.0,
                    false,
                    &theme,
                )),
                AlertPresentation::DesktopWindow(self.window.clone()),
            ),
            PermissionPresentation::ModalOverlay => (
                format!("Allow “{}” access?", self.model.requester),
                None,
                AlertPresentation::MobileModal,
            ),
        };

        WaosAlert {
            icon,
            title,
            badge: Some(self.model.capability.clone()),
            message: reason,
            detail: None,
            actions: vec![
                AlertAction {
                    label: "Don't Allow".to_owned(),
                    primary: false,
                    on_tap: self.on_deny.clone(),
                },
                AlertAction {
                    label: "Allow".to_owned(),
                    primary: true,
                    on_tap: self.on_allow.clone(),
                },
            ],
            presentation,
            on_confirm: Some(self.on_allow.clone()),
            on_cancel: Some(self.on_deny.clone()),
        }
        .into_widget()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use waft::testing::{WidgetTester, find};
    use waft_cupertino::CupertinoApp;

    use super::*;

    fn test_prompt(presentation: PermissionPresentation, width: f64, height: f64) {
        let mut tester = WidgetTester::with_view(
            waft_test::TestPlatform::new().on(waft::ui::TargetPlatform::MacOS),
            waft_test::TestView::new(width, height),
        );
        let allowed = Rc::new(Cell::new(0usize));
        let denied = Rc::new(Cell::new(0usize));

        let a = allowed.clone();
        let d = denied.clone();
        let widget = CupertinoApp::new()
            .debug_show_checked_mode_banner(false)
            .home(PermissionDialog {
                model: PermissionPromptModel {
                    requester: "zed".to_owned(),
                    capability: "packages.read".to_owned(),
                    reason: Some("open an interactive terminal shell".to_owned()),
                },
                icon_bytes: None,
                presentation,
                window: None,
                on_allow: Listener::new(move |_| a.set(a.get() + 1)),
                on_deny: Listener::new(move |_| d.set(d.get() + 1)),
            })
            .into_widget();

        tester.pump_widget(widget);
        assert!(!find::text("Allow").evaluate(&tester).is_empty());
        assert!(!find::text("Don't Allow").evaluate(&tester).is_empty());
        assert!(
            !find::text("open an interactive terminal shell")
                .evaluate(&tester)
                .is_empty()
        );

        tester.tap(find::text("Allow"));
        tester.pump();
        assert_eq!(allowed.get(), 1);
        assert_eq!(denied.get(), 0);

        tester.tap(find::text("Don't Allow"));
        tester.pump();
        assert_eq!(denied.get(), 1);
    }

    #[test]
    fn desktop_window_prompt_routes_allow_and_deny() {
        test_prompt(PermissionPresentation::DesktopWindow, 300.0, 268.0);
    }

    #[test]
    fn mobile_overlay_prompt_routes_allow_and_deny() {
        test_prompt(PermissionPresentation::ModalOverlay, 393.0, 852.0);
    }
}
