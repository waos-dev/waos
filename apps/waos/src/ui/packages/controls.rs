//! Shared low-level Cupertino primitives for the Packages & Sources sheet.

use waft::{
    BlurStyle, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration,
    BoxShadow, Center, ClipRSuperellipse, Color, ColoredBox, Column, CrossAxisAlignment,
    DecoratedBox, DecorationPosition, EdgeInsets, EdgeInsetsGeometry, Expanded, FontWeight,
    GestureDetector, Icon, IconData, IntoWidget, Listener, MainAxisSize, MouseRegion, Offset,
    Padding, RoundedSuperellipseBorder, Row, ShapeDecoration, SizedBox, Text, TextOverflow,
    TextStyle, WidgetRef,
};
use waft_cupertino::{CupertinoButton, CupertinoIcons};
use waft_services::SystemMouseCursors;

use crate::ui::components::WaosTheme;

/// Visual emphasis for compact App Store-style pill buttons inside the Packages sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PillStyle {
    /// Soft translucent accent fill + bold accent text (`Get`, `Update`, `Add`).
    TintedAccent,
    /// Subtle neutral fill + accent text (`Open`).
    NeutralAccent,
    /// Subtle neutral fill + secondary text (`Remove`).
    NeutralMuted,
}

/// Modern macOS / iOS pill button with restrained hover/tinted emphasis.
pub(super) fn pill_button(
    label: &str,
    style: PillStyle,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    let (bg, fg) = match style {
        PillStyle::TintedAccent => (theme.accent_tint, theme.accent),
        PillStyle::NeutralAccent => (theme.hover_fill, theme.accent),
        PillStyle::NeutralMuted => (theme.hover_fill, theme.text_secondary),
    };
    MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new().on_tap(on_tap).child(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(bg)
                        .border_radius(BorderRadius::circular(14.0)),
                )
                .child(
                    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 5.0, 14.0, 5.0)).child(
                        Text::new(label).style(
                            TextStyle::new()
                                .font_size(12.5)
                                .font_weight(FontWeight::W600)
                                .letter_spacing(0.0)
                                .color(fg),
                        ),
                    ),
                ),
            ),
        )
        .into_widget()
}

/// Subtle modern macOS Sequoia / iOS 18 sliding-style segmented pill switcher (`Packages` | `Sources`).
pub(super) fn segmented_switcher(
    left_label: &str,
    right_label: &str,
    right_selected: bool,
    right_has_alert: bool,
    theme: &WaosTheme,
    on_select_left: Listener,
    on_select_right: Listener,
) -> WidgetRef {
    let left_item = segment_item(left_label, !right_selected, false, theme, on_select_left);
    let right_item = segment_item(
        right_label,
        right_selected,
        right_has_alert,
        theme,
        on_select_right,
    );

    DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.hover_fill)
            .border_radius(BorderRadius::circular(9.0)),
    )
    .child(
        Padding::new(EdgeInsetsGeometry::all(2.0)).child(
            Row::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children([left_item, right_item]),
        ),
    )
    .into_widget()
}

fn segment_item(
    label: &str,
    selected: bool,
    show_alert_dot: bool,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    let mut deco = BoxDecoration::new().border_radius(BorderRadius::circular(7.0));
    if selected {
        deco = deco.color(theme.surface).box_shadow(vec![BoxShadow {
            color: Color::from_argb(24, 0, 0, 0),
            offset: Offset::new(0.0, 1.0),
            blur_radius: 3.0,
            spread_radius: 0.0,
            blur_style: BlurStyle::Normal,
        }]);
    }
    let text_color = if selected {
        theme.text_primary
    } else {
        theme.text_secondary
    };

    let mut content: Vec<WidgetRef> = vec![
        Text::new(label)
            .style(
                TextStyle::new()
                    .font_size(12.5)
                    .font_weight(if selected {
                        FontWeight::W600
                    } else {
                        FontWeight::W500
                    })
                    .letter_spacing(0.0)
                    .color(text_color),
            )
            .into_widget(),
    ];
    if show_alert_dot {
        content.push(
            DecoratedBox::new(
                BoxDecoration::new()
                    .color(theme.danger)
                    .border_radius(BorderRadius::circular(3.0)),
            )
            .child(SizedBox::new().width(6.0).height(6.0))
            .into_widget(),
        );
    }

    MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new().on_tap(on_tap).child(
                DecoratedBox::new(deco).child(
                    Padding::new(EdgeInsetsGeometry::from_ltrb(12.0, 4.0, 12.0, 4.0)).child(
                        Row::new()
                            .main_axis_size(MainAxisSize::Min)
                            .cross_axis_alignment(CrossAxisAlignment::Center)
                            .spacing(5.0)
                            .children(content),
                    ),
                ),
            ),
        )
        .into_widget()
}

/// Quiet uppercase Cupertino grouped-section header (`APPS`, `TOOLS`, `SUBSCRIBED SOURCES`).
pub(super) fn section_header(title: &str, theme: &WaosTheme) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(20.0, 14.0, 20.0, 6.0))
        .child(
            Text::new(title).style(
                TextStyle::new()
                    .font_size(11.0)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.4)
                    .color(theme.text_tertiary),
            ),
        )
        .into_widget()
}

/// Rounded Cupertino inset grouped card wrapping a stack of hairline-separated rows.
pub(super) fn grouped_card(rows: Vec<WidgetRef>, inset_left: f64, theme: &WaosTheme) -> WidgetRef {
    let mut children = Vec::with_capacity(rows.len() * 2);
    let total = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        children.push(row);
        if idx + 1 < total {
            children.push(
                Padding::new(EdgeInsetsGeometry::from_ltrb(inset_left, 0.0, 14.0, 0.0))
                    .child(hairline(theme))
                    .into_widget(),
            );
        }
    }

    let corners = BorderRadiusGeometry::circular(12.0);
    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 0.0, 16.0, 0.0))
        .child(
            ClipRSuperellipse::new().border_radius(corners).child(
                DecoratedBox::new(BoxDecoration::new().color(theme.surface_elevated)).child(
                    DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                        BorderSide::new(
                            theme.divider,
                            1.0,
                            BorderStyle::Solid,
                            BorderSide::STROKE_ALIGN_INSIDE,
                        ),
                        Some(corners),
                    )))
                    .position(DecorationPosition::Foreground)
                    .child(
                        Column::new()
                            .cross_axis_alignment(CrossAxisAlignment::Stretch)
                            .children(children),
                    ),
                ),
            ),
        )
        .into_widget()
}

/// Muted superellipse glyph tile used for command-line packages and source origin icons.
pub(super) fn glyph_tile(
    icon: IconData,
    size: f64,
    icon_size: f64,
    theme: &WaosTheme,
) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(size * 0.225);
    ClipRSuperellipse::new()
        .border_radius(corners)
        .child(
            DecoratedBox::new(BoxDecoration::new().color(theme.hover_fill)).child(
                DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                    BorderSide::new(
                        theme.divider,
                        1.0,
                        BorderStyle::Solid,
                        BorderSide::STROKE_ALIGN_INSIDE,
                    ),
                    Some(corners),
                )))
                .position(DecorationPosition::Foreground)
                .child(
                    SizedBox::new().width(size).height(size).child(
                        Center::new().child(
                            Icon::new(Some(icon))
                                .size(icon_size)
                                .color(theme.text_secondary),
                        ),
                    ),
                ),
            ),
        )
        .into_widget()
}

pub(super) fn trash_icon_button(theme: &WaosTheme, on_tap: Listener) -> WidgetRef {
    CupertinoButton::new(
        SizedBox::new()
            .width(26.0)
            .height(26.0)
            .child(
                Center::new().child(
                    Icon::new(Some(CupertinoIcons::trash()))
                        .size(15.0)
                        .color(theme.text_tertiary),
                ),
            )
            .into_widget(),
        Some(on_tap),
    )
    .padding(EdgeInsets::ZERO)
    .into_widget()
}

pub(super) fn inline_error_banner(
    error: &str,
    theme: &WaosTheme,
    on_dismiss: Listener,
) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 8.0, 12.0, 2.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(8.0)
                .children([
                    Expanded::new(
                        Text::new(error)
                            .max_lines(2)
                            .overflow(TextOverflow::Ellipsis)
                            .style(
                                TextStyle::new()
                                    .font_size(12.0)
                                    .letter_spacing(0.0)
                                    .color(theme.danger),
                            ),
                    )
                    .into_widget(),
                    CupertinoButton::new(
                        Icon::new(Some(CupertinoIcons::clear()))
                            .size(14.0)
                            .color(theme.text_tertiary)
                            .into_widget(),
                        Some(on_dismiss),
                    )
                    .padding(EdgeInsets::ZERO)
                    .into_widget(),
                ]),
        )
        .into_widget()
}

pub(super) fn hairline(theme: &WaosTheme) -> WidgetRef {
    ColoredBox::new(theme.divider)
        .child(SizedBox::new().height(1.0))
        .into_widget()
}
