//! Pure stateless Waft permission confirmation dialog rendered for runtime capability requests.

use std::fmt;

use waft::{
    App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BuildContext, Color, Column,
    CrossAxisAlignment, DecoratedBox, EdgeInsetsGeometry, Expanded, FontWeight, IntoWidget,
    Listener, MainAxisAlignment, Padding, Row, SizedBox, StatelessWidget, Text, TextStyle,
    WidgetRef,
};
use waft_cupertino::{CupertinoButton, CupertinoButtonSize};

use crate::host::PermissionPromptModel;

const BG_COLOR: Color = Color::from_argb(255, 24, 24, 27);
const BADGE_BG: Color = Color::from_argb(255, 36, 36, 40);
const BORDER_COLOR: Color = Color::from_argb(255, 58, 58, 64);
const TEXT_PRIMARY: Color = Color::from_argb(255, 244, 244, 246);
const TEXT_MUTED: Color = Color::from_argb(255, 161, 161, 170);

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
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let title = Text::new(format!("Allow \"{}\" access?", self.model.requester))
            .style(
                TextStyle::new()
                    .font_size(16.0)
                    .font_weight(FontWeight::W600)
                    .color(TEXT_PRIMARY),
            )
            .into_widget();

        let cap_badge = DecoratedBox::new(
            BoxDecoration::new()
                .color(BADGE_BG)
                .border_radius(BorderRadius::circular(6.0))
                .border(Border::all(
                    BORDER_COLOR,
                    1.0,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                )),
        )
        .child(
            Padding::new(EdgeInsetsGeometry::symmetric(6.0, 10.0)).child(
                Text::new(self.model.capability.clone())
                    .style(
                        TextStyle::new()
                            .font_size(13.0)
                            .font_weight(FontWeight::W500)
                            .color(TEXT_PRIMARY),
                    )
                    .into_widget(),
            ),
        )
        .into_widget();

        let reason_text =
            self.model.reason.clone().unwrap_or_else(|| {
                "This app is requesting additional system capability.".to_owned()
            });
        let reason = Text::new(reason_text)
            .style(TextStyle::new().font_size(13.0).color(TEXT_MUTED))
            .into_widget();

        let deny_btn = CupertinoButton::new(
            Text::new("Deny")
                .style(TextStyle::new().font_size(13.0).color(TEXT_PRIMARY))
                .into_widget(),
            Some(self.on_deny.clone()),
        )
        .size_style(CupertinoButtonSize::Small)
        .into_widget();

        let allow_btn = CupertinoButton::filled(
            Text::new("Allow")
                .style(
                    TextStyle::new()
                        .font_size(13.0)
                        .font_weight(FontWeight::W600),
                )
                .into_widget(),
            Some(self.on_allow.clone()),
        )
        .size_style(CupertinoButtonSize::Small)
        .into_widget();

        let actions = Row::new()
            .main_axis_alignment(MainAxisAlignment::End)
            .spacing(10.0)
            .children(vec![deny_btn, allow_btn])
            .into_widget();

        DecoratedBox::new(BoxDecoration::new().color(BG_COLOR))
            .child(
                Padding::new(EdgeInsetsGeometry::all(20.0)).child(
                    Column::new()
                        .cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .spacing(12.0)
                        .children(vec![
                            title,
                            cap_badge,
                            reason,
                            Expanded::new(SizedBox::new().into_widget()).into_widget(),
                            actions,
                        ]),
                ),
            )
            .into_widget()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use waft::testing::{WidgetTester, find};
    use waft::{Brightness, Directionality, TextDirection};
    use waft_cupertino::{CupertinoTheme, CupertinoThemeData};

    use super::*;

    #[test]
    fn renders_request_details_and_routes_allow_and_deny() {
        let mut tester = WidgetTester::new();
        let allowed = Rc::new(Cell::new(0usize));
        let denied = Rc::new(Cell::new(0usize));

        let a = allowed.clone();
        let d = denied.clone();
        let widget = Directionality::new(
            TextDirection::Ltr,
            CupertinoTheme::new(
                CupertinoThemeData::new().with_brightness(Brightness::Dark),
                PermissionDialog {
                    model: PermissionPromptModel {
                        requester: "zed".to_owned(),
                        capability: "process.spawn".to_owned(),
                        reason: Some("launch shell commands".to_owned()),
                    },
                    on_allow: Listener::new(move |_| a.set(a.get() + 1)),
                    on_deny: Listener::new(move |_| d.set(d.get() + 1)),
                }
                .into_widget(),
            )
            .into_widget(),
        )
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
