//! Unified WaOS alert dialog primitive (`WaosAlert`).
//!
//! Single visual language for every system confirmation and error alert:
//! - Desktop (`DesktopWindow` for standalone borderless TCC windows, `DesktopModal` for in-window
//!   Launcher alerts): macOS Sonoma/Sequoia continuous-superellipse card with optional icon, bold
//!   title, optional capability badge, calm body/detail copy, and pill action buttons.
//! - Phone / Tablet (`MobileModal`): native iOS `CupertinoAlertDialog` over a dimmed scrim.
//!
//! Both modes follow the ambient Light/Dark `CupertinoTheme` and handle `Enter` / `Escape`.

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{
    Alignment, AlignmentGeometry, App, BlurStyle, Border, BorderRadius, BorderRadiusGeometry,
    BorderSide, BorderStyle, BoxDecoration, BoxShadow, BuildContext, Center, ClipRSuperellipse,
    Color, Column, CrossAxisAlignment, DecoratedBox, DecorationPosition, EdgeInsets,
    EdgeInsetsGeometry, Expanded, Focus, FontWeight, GestureDetector, Handle, HitTestBehavior,
    Icon, IntoWidget, KeyEventResult, Listener, MainAxisAlignment, MainAxisSize, MouseRegion,
    Offset, Padding, RoundedSuperellipseBorder, Row, ShapeDecoration, SizedBox, State, StateData,
    StatefulWidget, StatelessWidget, Text, TextAlign, TextOverflow, TextStyle, WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction, CupertinoIcons};
use waft_embedder::WindowRef;
use waft_services::{KeyEvent, LogicalKeyboardKey, SystemMouseCursors};

use crate::logic::launcher::LauncherError;
use crate::ui::components::app_icon::app_icon_squircle;
use crate::ui::components::theme::WaosTheme;

const DESKTOP_CARD_RADIUS: f64 = 16.0;
const DESKTOP_MODAL_WIDTH: f64 = 300.0;

/// How a [`WaosAlert`] is presented on the current form factor.
#[derive(Clone)]
pub enum AlertPresentation {
    /// Standalone borderless OS alert window on Desktop (fills the window and supports dragging).
    DesktopWindow(Option<WindowRef>),
    /// Centered macOS TCC card over a dimmed scrim inside a Desktop window.
    DesktopModal,
    /// Native iOS `CupertinoAlertDialog` over a dimmed scrim inside a Phone/Tablet window.
    MobileModal,
}

impl fmt::Debug for AlertPresentation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AlertPresentation::DesktopWindow(_) => f.write_str("DesktopWindow"),
            AlertPresentation::DesktopModal => f.write_str("DesktopModal"),
            AlertPresentation::MobileModal => f.write_str("MobileModal"),
        }
    }
}

/// One action button rendered at the bottom of a [`WaosAlert`].
pub struct AlertAction {
    pub label: String,
    pub primary: bool,
    pub on_tap: Listener,
}

/// Unified adaptive alert dialog used by both permission prompts and error notifications.
pub struct WaosAlert {
    pub icon: Option<WidgetRef>,
    pub title: String,
    /// Optional compact pill badge under the title (e.g. `"packages.read"`).
    pub badge: Option<String>,
    pub message: String,
    /// Optional secondary muted detail block (e.g. concise technical error line).
    pub detail: Option<String>,
    pub actions: Vec<AlertAction>,
    pub presentation: AlertPresentation,
    pub on_confirm: Option<Listener>,
    pub on_cancel: Option<Listener>,
}

impl fmt::Debug for WaosAlert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaosAlert")
            .field("title", &self.title)
            .field("presentation", &self.presentation)
            .field("actions", &self.actions.len())
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for WaosAlert {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let body = match &self.presentation {
            AlertPresentation::DesktopWindow(window) => {
                self.build_desktop_card(&theme, true, window.clone())
            }
            AlertPresentation::DesktopModal => {
                let card = self.build_desktop_card(&theme, false, None);
                modal_scrim(&theme, card)
            }
            AlertPresentation::MobileModal => {
                let dialog = self.build_mobile_dialog(&theme);
                modal_scrim(&theme, dialog)
            }
        };

        let on_confirm = self.on_confirm.clone();
        let on_cancel = self.on_cancel.clone();
        Focus::new(body)
            .autofocus(true)
            .on_key_event(Rc::new(move |app, _node, event| match event {
                KeyEvent::Down(_) if event.logical_key() == LogicalKeyboardKey::ENTER => {
                    if let Some(cb) = &on_confirm {
                        cb.call(app);
                        KeyEventResult::Handled
                    } else {
                        KeyEventResult::Ignored
                    }
                }
                KeyEvent::Down(_) if event.logical_key() == LogicalKeyboardKey::ESCAPE => {
                    if let Some(cb) = &on_cancel {
                        cb.call(app);
                        KeyEventResult::Handled
                    } else {
                        KeyEventResult::Ignored
                    }
                }
                _ => KeyEventResult::Ignored,
            }))
            .into_widget()
    }
}

impl WaosAlert {
    fn build_desktop_card(
        &self,
        theme: &WaosTheme,
        fill_window: bool,
        drag_window: Option<WindowRef>,
    ) -> WidgetRef {
        let mut items: Vec<WidgetRef> = Vec::new();

        if let Some(icon) = &self.icon {
            items.push(icon.clone());
            items.push(SizedBox::new().height(12.0).into_widget());
        }

        items.push(
            Text::new(self.title.clone())
                .style(
                    TextStyle::new()
                        .font_size(14.5)
                        .font_weight(FontWeight::W700)
                        .letter_spacing(-0.1)
                        .color(theme.text_primary),
                )
                .text_align(TextAlign::Center)
                .into_widget(),
        );

        if let Some(badge) = &self.badge {
            items.push(SizedBox::new().height(8.0).into_widget());
            items.push(
                DecoratedBox::new(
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
                        Text::new(badge.clone())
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
                .into_widget(),
            );
        }

        items.push(SizedBox::new().height(8.0).into_widget());
        items.push(
            Text::new(self.message.clone())
                .style(
                    TextStyle::new()
                        .font_size(12.5)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .text_align(TextAlign::Center)
                .max_lines(4)
                .overflow(TextOverflow::Ellipsis)
                .into_widget(),
        );

        if let Some(detail) = &self.detail {
            items.push(SizedBox::new().height(8.0).into_widget());
            items.push(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(theme.hover_fill)
                        .border_radius(BorderRadius::circular(8.0)),
                )
                .child(
                    Padding::new(EdgeInsetsGeometry::symmetric(7.0, 10.0)).child(
                        Text::new(detail.clone())
                            .style(
                                TextStyle::new()
                                    .font_size(11.0)
                                    .letter_spacing(0.0)
                                    .color(theme.text_tertiary),
                            )
                            .text_align(TextAlign::Center)
                            .max_lines(3)
                            .overflow(TextOverflow::Ellipsis),
                    ),
                )
                .into_widget(),
            );
        }

        if fill_window {
            items.push(Expanded::new(SizedBox::new().into_widget()).into_widget());
        } else {
            items.push(SizedBox::new().height(18.0).into_widget());
        }

        let action_widgets: Vec<WidgetRef> = self
            .actions
            .iter()
            .map(|a| {
                Expanded::new(AlertButton {
                    label: a.label.clone(),
                    primary: a.primary,
                    on_tap: a.on_tap.clone(),
                })
                .into_widget()
            })
            .collect();

        items.push(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .spacing(10.0)
                .children(action_widgets)
                .into_widget(),
        );

        let column = if fill_window {
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children(items)
        } else {
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children(items)
        };

        let card_content =
            Padding::new(EdgeInsetsGeometry::from_ltrb(20.0, 22.0, 20.0, 18.0)).child(column);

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
        let rimmed = DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
            rim,
            Some(corners),
        )))
        .position(DecorationPosition::Foreground)
        .child(clipped);

        if fill_window {
            GestureDetector::new()
                .behavior(HitTestBehavior::Translucent)
                .on_pan_start(Rc::new(move |_app, _| {
                    if let Some(w) = &drag_window {
                        w.drag();
                    }
                }))
                .child(rimmed)
                .into_widget()
        } else {
            let shadow = BoxShadow::new(
                Color::from_argb(72, 0, 0, 0),
                Offset::new(0.0, 12.0),
                28.0,
                0.0,
                BlurStyle::Normal,
            );
            SizedBox::new()
                .width(DESKTOP_MODAL_WIDTH)
                .child(
                    DecoratedBox::new(
                        ShapeDecoration::new(RoundedSuperellipseBorder::new(
                            BorderSide::NONE,
                            Some(corners),
                        ))
                        .shadows(vec![shadow]),
                    )
                    .child(rimmed),
                )
                .into_widget()
        }
    }

    fn build_mobile_dialog(&self, theme: &WaosTheme) -> WidgetRef {
        let mut content_lines: Vec<WidgetRef> = Vec::new();
        if let Some(badge) = &self.badge {
            content_lines.push(
                Text::new(badge.clone())
                    .style(
                        TextStyle::new()
                            .font_size(12.5)
                            .font_weight(FontWeight::W600)
                            .letter_spacing(0.0)
                            .color(theme.text_primary),
                    )
                    .text_align(TextAlign::Center)
                    .into_widget(),
            );
            content_lines.push(SizedBox::new().height(4.0).into_widget());
        }
        content_lines.push(
            Text::new(self.message.clone())
                .style(
                    TextStyle::new()
                        .font_size(13.0)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .text_align(TextAlign::Center)
                .into_widget(),
        );
        if let Some(detail) = &self.detail {
            content_lines.push(SizedBox::new().height(6.0).into_widget());
            content_lines.push(
                Text::new(detail.clone())
                    .style(
                        TextStyle::new()
                            .font_size(11.0)
                            .letter_spacing(0.0)
                            .color(theme.text_tertiary),
                    )
                    .text_align(TextAlign::Center)
                    .max_lines(4)
                    .overflow(TextOverflow::Ellipsis)
                    .into_widget(),
            );
        }

        let actions: Vec<WidgetRef> = self
            .actions
            .iter()
            .map(|a| {
                let mut btn = CupertinoDialogAction::new(
                    Text::new(a.label.clone()).style(TextStyle::new().letter_spacing(0.0)),
                )
                .on_pressed(a.on_tap.clone());
                if a.primary {
                    btn = btn.is_default_action(true);
                }
                btn.into_widget()
            })
            .collect();

        Center::new()
            .child(
                CupertinoAlertDialog::new()
                    .title(
                        Text::new(self.title.clone()).style(
                            TextStyle::new()
                                .font_size(15.0)
                                .font_weight(FontWeight::W600)
                                .letter_spacing(-0.1),
                        ),
                    )
                    .content(
                        Padding::new(EdgeInsetsGeometry::only(6.0, 0.0, 0.0, 0.0)).child(
                            Column::new()
                                .main_axis_size(MainAxisSize::Min)
                                .cross_axis_alignment(CrossAxisAlignment::Center)
                                .children(content_lines),
                        ),
                    )
                    .actions(actions),
            )
            .into_widget()
    }
}

/// Builds a unified error alert (`DesktopModal` macOS TCC card on desktop, `MobileModal`
/// `CupertinoAlertDialog` on phone/tablet).
pub fn error_alert(
    error: &LauncherError,
    icon_bytes: Option<Arc<[u8]>>,
    presentation: AlertPresentation,
    theme: &WaosTheme,
    on_dismiss: Listener,
) -> WidgetRef {
    let icon = match &presentation {
        AlertPresentation::DesktopWindow(_) | AlertPresentation::DesktopModal => {
            if let Some(app_id) = &error.app_id {
                let name = error.app_name.as_deref().unwrap_or(app_id);
                Some(app_icon_squircle(
                    name, app_id, icon_bytes, 52.0, false, theme,
                ))
            } else {
                Some(
                    Icon::new(Some(CupertinoIcons::exclamationmark_triangle_fill()))
                        .size(40.0)
                        .color(theme.text_secondary)
                        .into_widget(),
                )
            }
        }
        AlertPresentation::MobileModal => None,
    };

    WaosAlert {
        icon,
        title: error.title.clone(),
        badge: None,
        message: error.message.clone(),
        detail: error.detail.clone(),
        actions: vec![AlertAction {
            label: "OK".to_owned(),
            primary: true,
            on_tap: on_dismiss.clone(),
        }],
        presentation,
        on_confirm: Some(on_dismiss.clone()),
        on_cancel: Some(on_dismiss),
    }
    .into_widget()
}

/// Centered dimmed backdrop holding a modal dialog card.
pub fn modal_scrim(theme: &WaosTheme, dialog: WidgetRef) -> WidgetRef {
    DecoratedBox::new(BoxDecoration::new().color(theme.scrim))
        .child(
            waft::Align::new()
                .alignment(AlignmentGeometry::Alignment(Alignment::CENTER))
                .child(Padding::new(EdgeInsets::all(20.0)).child(dialog)),
        )
        .into_widget()
}

/// Clean macOS-style alert pill button with subtle hover feedback.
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
