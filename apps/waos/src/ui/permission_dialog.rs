//! Permission confirmation UI adapting cleanly to Desktop (standalone macOS-style TCC alert
//! window) and Phone/Tablet (in-window iOS `CupertinoAlertDialog` overlay).
//!
//! Both modes follow the ambient Light/Dark `CupertinoTheme` and support `Enter` (Allow) and
//! `Escape` (Deny).

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{
    App, Border, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration,
    BuildContext, Center, ClipRSuperellipse, Color, Column, CrossAxisAlignment, DecoratedBox,
    DecorationPosition, EdgeInsetsGeometry, Expanded, Focus, FontWeight, GestureDetector, Handle,
    HitTestBehavior, IntoWidget, KeyEventResult, Listener, MainAxisAlignment, MouseRegion, Padding,
    RoundedSuperellipseBorder, Row, ShapeDecoration, SizedBox, State, StateData, StatefulWidget,
    StatelessWidget, Text, TextAlign, TextStyle, WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction};
use waft_embedder::WindowRef;
use waft_services::{KeyEvent, LogicalKeyboardKey, SystemMouseCursors};

use crate::host::PermissionPromptModel;
use crate::ui::theme::{WaosTheme, app_icon_squircle};

const DESKTOP_CARD_RADIUS: f64 = 16.0;

/// How [`PermissionDialog`] is hosted: standalone borderless desktop alert window vs. in-window
/// mobile/tablet modal overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionPresentation {
    /// Standalone OS alert window on desktop (macOS TCC style: icon + title + body + two pills).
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
        let body = match self.presentation {
            PermissionPresentation::DesktopWindow => self.build_desktop_alert(&theme),
            PermissionPresentation::ModalOverlay => self.build_mobile_alert(&theme),
        };

        let key_allow = self.on_allow.clone();
        let key_deny = self.on_deny.clone();
        Focus::new(body)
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

impl PermissionDialog {
    /// macOS Sonoma/Sequoia TCC-style standalone alert card filling its borderless window.
    fn build_desktop_alert(&self, theme: &WaosTheme) -> WidgetRef {
        let icon = app_icon_squircle(
            &self.model.requester,
            &self.model.requester,
            self.icon_bytes.clone(),
            52.0,
            false,
            theme,
        );

        let title = Text::new(format!("“{}” would like access", self.model.requester))
            .style(
                TextStyle::new()
                    .font_size(14.5)
                    .font_weight(FontWeight::W700)
                    .letter_spacing(-0.1)
                    .color(theme.text_primary),
            )
            .text_align(TextAlign::Center)
            .into_widget();

        let cap_pill = DecoratedBox::new(
            BoxDecoration::new()
                .color(theme.hover_fill)
                .border_radius(BorderRadius::circular(6.0))
                .border(Border::all(
                    theme.border,
                    1.0,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                )),
        )
        .child(
            Padding::new(EdgeInsetsGeometry::symmetric(3.0, 8.0)).child(
                Text::new(self.model.capability.clone())
                    .style(
                        TextStyle::new()
                            .font_size(11.5)
                            .font_weight(FontWeight::W600)
                            .letter_spacing(0.0)
                            .color(theme.text_primary),
                    )
                    .text_align(TextAlign::Center),
            ),
        )
        .into_widget();

        let reason_text = self.model.reason.clone().unwrap_or_else(|| {
            "This app is requesting an additional system capability.".to_owned()
        });
        let reason = Text::new(reason_text)
            .style(
                TextStyle::new()
                    .font_size(12.5)
                    .letter_spacing(0.0)
                    .color(theme.text_secondary),
            )
            .text_align(TextAlign::Center)
            .max_lines(3)
            .into_widget();

        let buttons = Row::new()
            .main_axis_alignment(MainAxisAlignment::SpaceBetween)
            .spacing(10.0)
            .children(vec![
                Expanded::new(AlertButton {
                    label: "Don't Allow".to_owned(),
                    primary: false,
                    on_tap: self.on_deny.clone(),
                })
                .into_widget(),
                Expanded::new(AlertButton {
                    label: "Allow".to_owned(),
                    primary: true,
                    on_tap: self.on_allow.clone(),
                })
                .into_widget(),
            ])
            .into_widget();

        let card_content = Padding::new(EdgeInsetsGeometry::from_ltrb(20.0, 22.0, 20.0, 18.0))
            .child(
                Column::new()
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .children(vec![
                        icon,
                        SizedBox::new().height(12.0).into_widget(),
                        title,
                        SizedBox::new().height(8.0).into_widget(),
                        cap_pill,
                        SizedBox::new().height(8.0).into_widget(),
                        reason,
                        Expanded::new(SizedBox::new().into_widget()).into_widget(),
                        buttons,
                    ]),
            );

        let corners = BorderRadiusGeometry::circular(DESKTOP_CARD_RADIUS);
        let rim = BorderSide::new(
            theme.border,
            1.0,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        );
        let clipped = ClipRSuperellipse::new().border_radius(corners).child(
            DecoratedBox::new(BoxDecoration::new().color(theme.surface)).child(card_content),
        );
        let card = DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
            rim,
            Some(corners),
        )))
        .position(DecorationPosition::Foreground)
        .child(clipped);

        let drag_window = self.window.clone();
        GestureDetector::new()
            .behavior(HitTestBehavior::Translucent)
            .on_pan_start(Rc::new(move |_app, _| {
                if let Some(w) = &drag_window {
                    w.drag();
                }
            }))
            .child(card)
            .into_widget()
    }

    /// Native iOS `CupertinoAlertDialog` for single-window phone/tablet modal overlay.
    fn build_mobile_alert(&self, theme: &WaosTheme) -> WidgetRef {
        let title = Text::new(format!("Allow “{}” access?", self.model.requester))
            .style(TextStyle::new().letter_spacing(0.0));

        let detail = match &self.model.reason {
            Some(reason) => format!("{}\n{}", self.model.capability, reason),
            None => format!(
                "{}\nThis app is requesting an additional system capability.",
                self.model.capability
            ),
        };
        let content = Padding::new(EdgeInsetsGeometry::only(6.0, 0.0, 0.0, 0.0)).child(
            Text::new(detail)
                .style(
                    TextStyle::new()
                        .font_size(13.0)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .text_align(TextAlign::Center),
        );

        let deny_action = CupertinoDialogAction::new(Text::new("Don't Allow"))
            .on_pressed(self.on_deny.clone())
            .into_widget();
        let allow_action = CupertinoDialogAction::new(Text::new("Allow"))
            .is_default_action(true)
            .on_pressed(self.on_allow.clone())
            .into_widget();

        Center::new()
            .child(
                CupertinoAlertDialog::new()
                    .title(title)
                    .content(content)
                    .actions(vec![deny_action, allow_action]),
            )
            .into_widget()
    }
}

/// Clean macOS-style alert button with subtle hover feedback.
struct AlertButton {
    label: String,
    primary: bool,
    on_tap: Listener,
}

impl fmt::Debug for AlertButton {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlertButton")
            .field("label", &self.label)
            .field("primary", &self.primary)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for AlertButton {
    type State = AlertButtonState;

    fn create_state(&self) -> AlertButtonState {
        AlertButtonState {
            state: StateData::new(),
            hovered: false,
        }
    }
}

struct AlertButtonState {
    state: StateData<AlertButton>,
    hovered: bool,
}

impl State for AlertButtonState {
    type Widget = AlertButton;
    waft::state_accessors!();

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let hovered = app.get(self).hovered;
        let w = self.widget(app);
        let label = w.label.clone();
        let primary = w.primary;
        let on_tap = w.on_tap.clone();

        let bg = if primary {
            if hovered {
                Color::from_argb(230, 0, 122, 255)
            } else {
                theme.accent
            }
        } else if hovered {
            theme.border
        } else {
            theme.hover_fill
        };
        let fg = if primary {
            Color::from_argb(255, 255, 255, 255)
        } else {
            theme.text_primary
        };

        let mut deco = BoxDecoration::new()
            .color(bg)
            .border_radius(BorderRadius::circular(8.0));
        if !primary {
            deco = deco.border(Border::all(
                theme.border,
                1.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            ));
        }

        MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .on_enter(Rc::new(move |app, _| {
                self.set_state(app, |s| s.hovered = true);
            }))
            .on_exit(Rc::new(move |app, _| {
                self.set_state(app, |s| s.hovered = false);
            }))
            .child(
                GestureDetector::new().on_tap(on_tap).child(
                    DecoratedBox::new(deco).child(
                        SizedBox::new().height(30.0).child(
                            Center::new().child(
                                Text::new(label)
                                    .style(
                                        TextStyle::new()
                                            .font_size(13.0)
                                            .font_weight(if primary {
                                                FontWeight::W600
                                            } else {
                                                FontWeight::W500
                                            })
                                            .letter_spacing(0.0)
                                            .color(fg),
                                    )
                                    .max_lines(1),
                            ),
                        ),
                    ),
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
        if presentation == PermissionPresentation::DesktopWindow {
            assert!(
                !find::text("open an interactive terminal shell")
                    .evaluate(&tester)
                    .is_empty()
            );
        }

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
