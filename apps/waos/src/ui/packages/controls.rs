//! Shared low-level Cupertino primitives for the Packages & Sources sheet.

use std::rc::Rc;
use std::time::Duration;

use waft::{
    Align, Alignment, AnimatedAlign, AnimatedContainer, App, BlurStyle, BorderRadius,
    BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration, BoxShadow, BuildContext, Center,
    ClipRRect, ClipRSuperellipse, Color, ColoredBox, Column, CrossAxisAlignment, Curves,
    DecoratedBox, DecorationPosition, EdgeInsets, EdgeInsetsGeometry, Expanded, FontWeight,
    FractionallySizedBox, GestureDetector, Hero, Icon, IconData, IntoWidget, Listener,
    MainAxisSize, MouseRegion, Offset, Padding, RoundedSuperellipseBorder, Row, ScrollBehaviorRef,
    ScrollConfiguration, ShapeDecoration, Size, SizedBox, Stack, StackFit, Text, TextOverflow,
    TextStyle, WidgetRef,
};
use waft_cupertino::{CupertinoActivityIndicator, CupertinoButton, CupertinoIcons};
use waft_services::SystemMouseCursors;

use crate::ui::components::{PressableScale, WaosTheme};

/// Scroll behavior matching the ambient platform physics while hiding scrollbars
/// (used on horizontal carousels and filter chip bars where edge-peeking implies scrollability).
pub(super) fn no_scrollbar_behavior(app: &mut App, context: BuildContext) -> ScrollBehaviorRef {
    ScrollBehaviorRef::new(
        ScrollConfiguration::of(app, context)
            .copy_with()
            .scrollbars(false),
    )
}

/// Wraps a package icon in a shared `Hero` tag so it flies and scales smoothly between
/// `PackagesPage` and `PackageDetailPage` (including interactive iOS swipe-back gestures).
pub(super) fn package_icon_hero(pkg_id: &str, icon: WidgetRef) -> WidgetRef {
    Hero::new(Rc::new(format!("waos:pkg-icon:{pkg_id}")), icon)
        .transition_on_user_gestures(true)
        .into_widget()
}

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

/// Fixed dimensions for right-aligned primary package row actions (`Get`, `Open`, `Update`,
/// `Remove`, and download progress pill) so every row aligns cleanly into one column.
pub(super) const PRIMARY_ACTION_WIDTH: f64 = 72.0;
pub(super) const PRIMARY_ACTION_HEIGHT: f64 = 28.0;

/// Fixed-width primary action pill for package rows (`Get`, `Open`, `Update`, `Remove`).
pub(super) fn action_pill_button(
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
    PressableScale::new(
        SizedBox::new()
            .width(PRIMARY_ACTION_WIDTH)
            .height(PRIMARY_ACTION_HEIGHT)
            .child(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(bg)
                        .border_radius(BorderRadius::circular(14.0)),
                )
                .child(
                    Center::new().child(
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
        on_tap,
    )
    .pressed_scale(0.94)
    .into_widget()
}

/// Cupertino-style download progress pill occupying the exact same footprint as `action_pill_button`.
///
/// Renders a smooth left-to-right progress fill with centered percentage during byte streaming,
/// or a centered `CupertinoActivityIndicator` while resolving/verifying/removing.
pub(super) fn install_progress_pill(
    progress_permille: Option<u16>,
    theme: &WaosTheme,
) -> WidgetRef {
    let Some(permille) = progress_permille else {
        return SizedBox::new()
            .width(PRIMARY_ACTION_WIDTH)
            .height(PRIMARY_ACTION_HEIGHT)
            .child(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(theme.hover_fill)
                        .border_radius(BorderRadius::circular(14.0)),
                )
                .child(Center::new().child(CupertinoActivityIndicator::new().radius(7.5))),
            )
            .into_widget();
    };

    let fraction = (f64::from(permille.min(1000)) / 1000.0).clamp(0.0, 1.0);
    let percent = permille.min(1000) / 10;
    let label = format!("{percent}%");

    SizedBox::new()
        .width(PRIMARY_ACTION_WIDTH)
        .height(PRIMARY_ACTION_HEIGHT)
        .child(
            ClipRRect::new()
                .border_radius(BorderRadiusGeometry::circular(14.0))
                .child(
                    DecoratedBox::new(BoxDecoration::new().color(theme.hover_fill)).child(
                        Stack::new().fit(StackFit::Expand).children([
                            Align::new()
                                .alignment(Alignment::CENTER_LEFT.into())
                                .child(
                                    FractionallySizedBox::new()
                                        .width_factor(fraction)
                                        .height_factor(1.0)
                                        .child(ColoredBox::new(theme.accent_tint)),
                                )
                                .into_widget(),
                            Center::new()
                                .child(
                                    Text::new(label).style(
                                        TextStyle::new()
                                            .font_size(11.5)
                                            .font_weight(FontWeight::W600)
                                            .letter_spacing(0.0)
                                            .color(theme.accent),
                                    ),
                                )
                                .into_widget(),
                        ]),
                    ),
                ),
        )
        .into_widget()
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
    PressableScale::new(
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
        on_tap,
    )
    .pressed_scale(0.94)
    .into_widget()
}

/// Modern macOS Sequoia / iOS 18 sliding-thumb segmented switcher (`Discover` | `Installed`)
/// with smooth spring-like horizontal thumb gliding via `AnimatedAlign`.
pub(super) fn segmented_switcher(
    left_label: &str,
    right_label: &str,
    right_selected: bool,
    right_badge_color: Option<Color>,
    theme: &WaosTheme,
    on_select_left: Listener,
    on_select_right: Listener,
) -> WidgetRef {
    let thumb_align = if right_selected {
        Alignment::CENTER_RIGHT
    } else {
        Alignment::CENTER_LEFT
    };
    let thumb = AnimatedAlign::new(thumb_align.into(), Duration::from_millis(220))
        .curve(Curves::ease_out_cubic())
        .child(
            FractionallySizedBox::new()
                .width_factor(0.5)
                .height_factor(1.0)
                .child(DecoratedBox::new(
                    BoxDecoration::new()
                        .color(theme.surface)
                        .border_radius(BorderRadius::circular(7.0))
                        .box_shadow(vec![BoxShadow {
                            color: Color::from_argb(24, 0, 0, 0),
                            offset: Offset::new(0.0, 1.0),
                            blur_radius: 3.0,
                            spread_radius: 0.0,
                            blur_style: BlurStyle::Normal,
                        }]),
                )),
        )
        .into_widget();

    let left_item = Expanded::new(segment_item(
        left_label,
        !right_selected,
        None,
        theme,
        on_select_left,
    ))
    .into_widget();
    let right_item = Expanded::new(segment_item(
        right_label,
        right_selected,
        right_badge_color,
        theme,
        on_select_right,
    ))
    .into_widget();

    let labels = Row::new()
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .children([left_item, right_item])
        .into_widget();

    DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.hover_fill)
            .border_radius(BorderRadius::circular(9.0)),
    )
    .child(
        SizedBox::new().width(184.0).height(30.0).child(
            Padding::new(EdgeInsetsGeometry::all(2.0))
                .child(Stack::new().fit(StackFit::Expand).children([thumb, labels])),
        ),
    )
    .into_widget()
}

fn segment_item(
    label: &str,
    selected: bool,
    badge_color: Option<Color>,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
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
    if let Some(dot_color) = badge_color {
        content.push(
            DecoratedBox::new(
                BoxDecoration::new()
                    .color(dot_color)
                    .border_radius(BorderRadius::circular(3.0)),
            )
            .child(SizedBox::new().width(6.0).height(6.0))
            .into_widget(),
        );
    }

    MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .behavior(waft::HitTestBehavior::Opaque)
                .on_tap(on_tap)
                .child(
                    Center::new().child(
                        Row::new()
                            .main_axis_size(MainAxisSize::Min)
                            .cross_axis_alignment(CrossAxisAlignment::Center)
                            .spacing(5.0)
                            .children(content),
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

/// Side inset between a grouped card and the screen edge.
pub(super) const GROUPED_CARD_SIDE_INSET: f64 = 16.0;

/// Rounded Cupertino inset grouped card wrapping a stack of hairline-separated rows, inset
/// `GROUPED_CARD_SIDE_INSET` from both screen edges.
pub(super) fn grouped_card(rows: Vec<WidgetRef>, inset_left: f64, theme: &WaosTheme) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(
        GROUPED_CARD_SIDE_INSET,
        0.0,
        GROUPED_CARD_SIDE_INSET,
        0.0,
    ))
    .child(grouped_card_surface(rows, inset_left, theme))
    .into_widget()
}

/// The rounded surface of a [`grouped_card`] filling its parent's width; hairlines start
/// `inset_left` from its leading edge.
pub(super) fn grouped_card_surface(
    rows: Vec<WidgetRef>,
    inset_left: f64,
    theme: &WaosTheme,
) -> WidgetRef {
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
    ClipRSuperellipse::new()
        .border_radius(corners)
        .child(
            DecoratedBox::new(BoxDecoration::new().color(theme.surface_elevated)).child(
                DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                    BorderSide::new(
                        theme.divider,
                        0.5,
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
        )
        .into_widget()
}

/// Muted superellipse glyph tile used for empty-state illustrations.
pub(super) fn glyph_tile(
    icon: IconData,
    size: f64,
    icon_size: f64,
    theme: &WaosTheme,
) -> WidgetRef {
    tinted_glyph_tile(
        icon,
        size,
        icon_size,
        theme.text_secondary,
        theme.hover_fill,
    )
}

/// Cupertino Settings-style tinted superellipse icon badge.
pub(super) fn tinted_glyph_tile(
    icon: IconData,
    size: f64,
    icon_size: f64,
    tint: Color,
    background: Color,
) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(size * 0.225);
    ClipRSuperellipse::new()
        .border_radius(corners)
        .child(
            DecoratedBox::new(BoxDecoration::new().color(background)).child(
                SizedBox::new()
                    .width(size)
                    .height(size)
                    .child(Center::new().child(Icon::new(Some(icon)).size(icon_size).color(tint))),
            ),
        )
        .into_widget()
}

/// Bold App Store-style section header (`Apps`, `Command-Line Tools`, `Updates`) with optional
/// right-aligned action link (`See All`, `Update All`) or quiet count label.
pub(super) fn store_section_header(
    title: &str,
    action: Option<(&str, Listener)>,
    trailing_caption: Option<String>,
    theme: &WaosTheme,
) -> WidgetRef {
    let mut row_children: Vec<WidgetRef> = vec![
        Expanded::new(
            Text::new(title)
                .max_lines(1)
                .overflow(TextOverflow::Ellipsis)
                .style(
                    TextStyle::new()
                        .font_size(17.5)
                        .font_weight(FontWeight::W700)
                        .letter_spacing(-0.3)
                        .color(theme.text_primary),
                ),
        )
        .into_widget(),
    ];

    if let Some((label, on_tap)) = action {
        row_children.push(
            MouseRegion::new()
                .cursor(SystemMouseCursors::CLICK.into())
                .child(
                    CupertinoButton::new(
                        Text::new(label)
                            .style(
                                TextStyle::new()
                                    .font_size(13.5)
                                    .font_weight(FontWeight::W500)
                                    .letter_spacing(0.0)
                                    .color(theme.accent),
                            )
                            .into_widget(),
                        Some(on_tap),
                    )
                    .padding(EdgeInsets::from_ltrb(6.0, 2.0, 0.0, 2.0)),
                )
                .into_widget(),
        );
    } else if let Some(caption) = trailing_caption {
        row_children.push(
            Text::new(caption)
                .style(
                    TextStyle::new()
                        .font_size(12.5)
                        .letter_spacing(0.0)
                        .color(theme.text_tertiary),
                )
                .into_widget(),
        );
    }

    Padding::new(EdgeInsetsGeometry::from_ltrb(18.0, 18.0, 18.0, 8.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(8.0)
                .children(row_children),
        )
        .into_widget()
}

/// Filter chip pill used in the horizontal category bar (`All`, `Apps`, `CLI Tools`)
/// with smooth color interpolation (`AnimatedContainer`) and tactile press feedback.
pub(super) fn filter_chip(
    label: &str,
    selected: bool,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(16.0);
    let (bg, fg, border_color) = if selected {
        (
            theme.accent,
            Color::from_argb(255, 255, 255, 255),
            Color::from_argb(0, 0, 0, 0),
        )
    } else {
        (theme.surface_elevated, theme.text_primary, theme.divider)
    };

    let chip = ClipRSuperellipse::new().border_radius(corners).child(
        AnimatedContainer::new(Duration::from_millis(180))
            .curve(Curves::ease_out())
            .decoration(BoxDecoration::new().color(bg))
            .foreground_decoration(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                BorderSide::new(
                    border_color,
                    0.5,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                ),
                Some(corners),
            )))
            .padding(EdgeInsetsGeometry::from_ltrb(14.0, 6.0, 14.0, 6.0))
            .child(
                Text::new(label).style(
                    TextStyle::new()
                        .font_size(13.0)
                        .font_weight(if selected {
                            FontWeight::W600
                        } else {
                            FontWeight::W500
                        })
                        .letter_spacing(-0.1)
                        .color(fg),
                ),
            ),
    );

    PressableScale::new(chip, on_tap)
        .pressed_scale(0.95)
        .into_widget()
}

/// Cupertino Settings-style grouped destructive action row (e.g. "Remove Package").
pub(super) fn destructive_card_button(
    label: &str,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    let row = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .behavior(waft::HitTestBehavior::Opaque)
                .on_tap(on_tap)
                .child(
                    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 12.0, 14.0, 12.0)).child(
                        Center::new().child(
                            Text::new(label).style(
                                TextStyle::new()
                                    .font_size(14.0)
                                    .font_weight(FontWeight::W500)
                                    .letter_spacing(0.0)
                                    .color(theme.danger),
                            ),
                        ),
                    ),
                ),
        )
        .into_widget();
    grouped_card(vec![row], 14.0, theme)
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

/// Key-value metadata row inside a Cupertino inset grouped details card.
pub(super) fn info_row(label: &str, value: &str, theme: &WaosTheme) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 10.0, 14.0, 10.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([
                    Text::new(label)
                        .style(
                            TextStyle::new()
                                .font_size(13.0)
                                .letter_spacing(0.0)
                                .color(theme.text_secondary),
                        )
                        .into_widget(),
                    Expanded::new(
                        Text::new(value)
                            .text_align(waft::TextAlign::Right)
                            .max_lines(1)
                            .overflow(TextOverflow::Ellipsis)
                            .style(
                                TextStyle::new()
                                    .font_size(13.0)
                                    .font_weight(FontWeight::W500)
                                    .letter_spacing(0.0)
                                    .color(theme.text_primary),
                            ),
                    )
                    .into_widget(),
                ]),
        )
        .into_widget()
}

/// Tappable navigation/action row with a custom leading widget, title/subtitle, and chevron.
pub(super) fn nav_row(
    leading: WidgetRef,
    title: &str,
    subtitle: Option<&str>,
    trailing_label: Option<(&str, Color)>,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    let mut text_lines = vec![
        Text::new(title)
            .max_lines(1)
            .overflow(TextOverflow::Ellipsis)
            .style(
                TextStyle::new()
                    .font_size(13.5)
                    .font_weight(FontWeight::W500)
                    .letter_spacing(0.0)
                    .color(theme.text_primary),
            )
            .into_widget(),
    ];
    if let Some(sub) = subtitle {
        text_lines.push(
            Text::new(sub)
                .max_lines(1)
                .overflow(TextOverflow::Ellipsis)
                .style(
                    TextStyle::new()
                        .font_size(11.5)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .into_widget(),
        );
    }

    let mut row_items: Vec<WidgetRef> = vec![
        leading,
        Expanded::new(
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Start)
                .spacing(1.5)
                .children(text_lines),
        )
        .into_widget(),
    ];
    if let Some((badge, color)) = trailing_label {
        row_items.push(
            Text::new(badge)
                .style(
                    TextStyle::new()
                        .font_size(12.0)
                        .font_weight(FontWeight::W500)
                        .letter_spacing(0.0)
                        .color(color),
                )
                .into_widget(),
        );
    }
    row_items.push(
        Icon::new(Some(CupertinoIcons::right_chevron()))
            .size(13.0)
            .color(theme.text_tertiary)
            .into_widget(),
    );

    MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .behavior(waft::HitTestBehavior::Opaque)
                .on_tap(on_tap)
                .child(
                    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 10.0, 12.0, 10.0)).child(
                        Row::new()
                            .cross_axis_alignment(CrossAxisAlignment::Center)
                            .spacing(10.0)
                            .children(row_items),
                    ),
                ),
        )
        .into_widget()
}

/// Outer extent of every nav-bar action (`nav_icon_button` and the `nav_refresh_action`
/// spinner), so swapping one for another never moves its neighbours.
pub(super) const NAV_ACTION_EXTENT: f64 = 36.0;

/// Compact nav-bar icon button tinted with `theme.accent` (matching Cupertino navigation chrome)
/// and optional corner error dot (e.g. unreachable Sources badge).
pub(super) fn nav_icon_button(
    icon: IconData,
    alert_dot: bool,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    let glyph = Center::new().child(Icon::new(Some(icon)).size(19.0).color(theme.accent));
    let content: WidgetRef = if alert_dot {
        Stack::new()
            .fit(StackFit::Expand)
            .children([
                glyph.into_widget(),
                Align::new()
                    .alignment(Alignment::TOP_RIGHT.into())
                    .child(
                        Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 5.0, 4.0, 0.0)).child(
                            DecoratedBox::new(
                                BoxDecoration::new()
                                    .color(theme.danger)
                                    .border_radius(BorderRadius::circular(3.5)),
                            )
                            .child(SizedBox::new().width(7.0).height(7.0)),
                        ),
                    )
                    .into_widget(),
            ])
            .into_widget()
    } else {
        glyph.into_widget()
    };

    MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            CupertinoButton::new(
                SizedBox::new()
                    .width(NAV_ACTION_EXTENT)
                    .height(NAV_ACTION_EXTENT)
                    .child(content)
                    .into_widget(),
                Some(on_tap),
            )
            .minimum_size(Size::new(NAV_ACTION_EXTENT, NAV_ACTION_EXTENT))
            .padding(EdgeInsets::ZERO),
        )
        .into_widget()
}

/// Nav-bar `Refresh` button, or its activity indicator in the same `NAV_ACTION_EXTENT` box
/// while `refreshing`.
pub(super) fn nav_refresh_action(
    refreshing: bool,
    theme: &WaosTheme,
    on_refresh: Listener,
) -> WidgetRef {
    if !refreshing {
        return nav_icon_button(CupertinoIcons::arrow_clockwise(), false, theme, on_refresh);
    }
    SizedBox::new()
        .width(NAV_ACTION_EXTENT)
        .height(NAV_ACTION_EXTENT)
        .child(Center::new().child(CupertinoActivityIndicator::new().radius(7.0)))
        .into_widget()
}

/// Renders a single clean right-aligned package CTA (`Get`, `Update`, `Open`, `Installed`/`Remove`,
/// or download progress pill) without cluttering rows with inline destructive icons.
pub(super) fn package_action_controls(
    pkg: &crate::logic::sources::StorePackageModel,
    allow_cli_remove: bool,
    theme: &WaosTheme,
    on_install: waft::ValueChanged<String>,
    on_uninstall: waft::ValueChanged<String>,
    on_open_app: waft::ValueChanged<String>,
    on_inspect: Option<waft::ValueChanged<String>>,
) -> WidgetRef {
    use crate::logic::sources::PackageInstallState;
    use waos_cap_packages::Presentation;

    let id = pkg.id.clone();
    let is_window = pkg.presentation == Presentation::Window;
    match pkg.state {
        PackageInstallState::Available => action_pill_button(
            "Get",
            PillStyle::TintedAccent,
            theme,
            Listener::new(move |app| on_install(app, id.clone())),
        ),
        PackageInstallState::Installing { progress_permille } => {
            install_progress_pill(progress_permille, theme)
        }
        PackageInstallState::Installed { updatable: true } => action_pill_button(
            "Update",
            PillStyle::TintedAccent,
            theme,
            Listener::new(move |app| on_install(app, id.clone())),
        ),
        PackageInstallState::Installed { updatable: false } if is_window => action_pill_button(
            "Open",
            PillStyle::NeutralAccent,
            theme,
            Listener::new(move |app| on_open_app(app, id.clone())),
        ),
        PackageInstallState::Installed { updatable: false } if allow_cli_remove => {
            action_pill_button(
                "Remove",
                PillStyle::NeutralMuted,
                theme,
                Listener::new(move |app| on_uninstall(app, id.clone())),
            )
        }
        PackageInstallState::Installed { updatable: false } => {
            let inspect_tap = match on_inspect {
                Some(cb) => Listener::new(move |app| cb(app, id.clone())),
                None => Listener::new(|_| {}),
            };
            MouseRegion::new()
                .cursor(SystemMouseCursors::CLICK.into())
                .child(
                    GestureDetector::new().on_tap(inspect_tap).child(
                        SizedBox::new()
                            .width(PRIMARY_ACTION_WIDTH)
                            .height(PRIMARY_ACTION_HEIGHT)
                            .child(
                                DecoratedBox::new(
                                    BoxDecoration::new()
                                        .color(theme.hover_fill)
                                        .border_radius(BorderRadius::circular(14.0)),
                                )
                                .child(
                                    Center::new().child(
                                        Icon::new(Some(CupertinoIcons::checkmark_alt()))
                                            .size(16.0)
                                            .color(theme.text_secondary),
                                    ),
                                ),
                            ),
                    ),
                )
                .into_widget()
        }
    }
}
