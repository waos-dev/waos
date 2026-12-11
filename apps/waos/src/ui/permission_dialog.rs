//! Native Cupertino permission confirmation dialog for runtime capability requests.
//!
//! Renders as a standard [`CupertinoAlertDialog`] following the ambient Light/Dark `CupertinoTheme`,
//! so it feels native both in a standalone desktop permission window and inside the mobile/tablet
//! modal scrim overlay. Supports `Enter` (Allow) and `Escape` (Deny).

use std::fmt;
use std::rc::Rc;

use waft::{
    App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BuildContext, Center,
    Column, CrossAxisAlignment, DecoratedBox, EdgeInsetsGeometry, Focus, FontWeight, IntoWidget,
    KeyEventResult, Listener, MainAxisSize, Padding, StatelessWidget, Text, TextAlign, TextStyle,
    WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction};
use waft_services::{KeyEvent, LogicalKeyboardKey};

use crate::host::PermissionPromptModel;
use crate::ui::theme::WaosTheme;

/// Pure stateless permission prompt view driven by [`PermissionPromptModel`] and two callbacks.
pub struct PermissionDialog {
    pub model: PermissionPromptModel,
    pub on_allow: Listener,
    pub on_deny: Listener,
}

impl fmt::Debug for PermissionDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermissionDialog")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for PermissionDialog {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let title = Text::new(format!("Allow \"{}\" access?", self.model.requester));

        let cap_badge = DecoratedBox::new(
            BoxDecoration::new()
                .color(theme.surface_elevated)
                .border_radius(BorderRadius::circular(6.0))
                .border(Border::all(
                    theme.border,
                    1.0,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                )),
        )
        .child(
            Padding::new(EdgeInsetsGeometry::symmetric(4.0, 10.0)).child(
                Text::new(self.model.capability.clone())
                    .style(
                        TextStyle::new()
                            .font_size(12.0)
                            .font_weight(FontWeight::W600)
                            .color(theme.text_primary),
                    )
                    .text_align(TextAlign::Center),
            ),
        )
        .into_widget();

        let reason_text = self.model.reason.clone().unwrap_or_else(|| {
            "This app is requesting additional system capability.".to_owned()
        });
        let content = Padding::new(EdgeInsetsGeometry::only(8.0, 0.0, 0.0, 0.0))
            .child(
                Column::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(8.0)
                    .children(vec![
                        cap_badge,
                        Text::new(reason_text)
                            .style(TextStyle::new().font_size(13.0).color(theme.text_secondary))
                            .text_align(TextAlign::Center)
                            .into_widget(),
                    ]),
            )
            .into_widget();

        let deny_action = CupertinoDialogAction::new(Text::new("Deny"))
            .on_pressed(self.on_deny.clone())
            .into_widget();
        let allow_action = CupertinoDialogAction::new(Text::new("Allow"))
            .is_default_action(true)
            .on_pressed(self.on_allow.clone())
            .into_widget();

        let dialog = CupertinoAlertDialog::new()
            .title(title)
            .content(content)
            .actions(vec![deny_action, allow_action]);

        let key_allow = self.on_allow.clone();
        let key_deny = self.on_deny.clone();
        Focus::new(Center::new().child(dialog))
            .autofocus(true)
            .on_key_event(Rc::new(move |app, _node, event| match event {
                KeyEvent::Down(_) if event.logical_key() == LogicalKeyboardKey::ENTER => {
                    key_allow.call(app);
                    KeyEventResult::Handled
                }
                KeyEvent::Down(_) if event.logical_key() == LogicalKeyboardKey::ESCAPE => {
                    key_deny.call(app);
                    KeyEventResult::Handled
                }
                _ => KeyEventResult::Ignored,
            }))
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

    #[test]
    fn renders_request_details_and_routes_allow_and_deny() {
        let mut tester = WidgetTester::new();
        let allowed = Rc::new(Cell::new(0usize));
        let denied = Rc::new(Cell::new(0usize));

        let a = allowed.clone();
        let d = denied.clone();
        let widget = CupertinoApp::new()
            .home(PermissionDialog {
                model: PermissionPromptModel {
                    requester: "zed".to_owned(),
                    capability: "process.spawn".to_owned(),
                    reason: Some("launch shell commands".to_owned()),
                },
                on_allow: Listener::new(move |_| a.set(a.get() + 1)),
                on_deny: Listener::new(move |_| d.set(d.get() + 1)),
            })
            .into_widget();

        tester.pump_widget(widget);
        assert!(!find::text("process.spawn").evaluate(&tester).is_empty());
        assert!(
            !find::text("launch shell commands")
                .evaluate(&tester)
                .is_empty()
        );

        tester.tap(find::text("Allow"));
        tester.pump();
        assert_eq!(allowed.get(), 1);
        assert_eq!(denied.get(), 0);

        tester.tap(find::text("Deny"));
        tester.pump();
        assert_eq!(denied.get(), 1);
    }
}
