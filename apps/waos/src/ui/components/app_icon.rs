//! Apple continuous-superellipse app icon artwork with deterministic fallback gradient, running
//! status dot, and launching spinner overlay.

use std::sync::Arc;

use waft::{
    Alignment, AlignmentGeometry, BlurStyle, Border, BorderRadius, BorderRadiusGeometry,
    BorderSide, BorderStyle, BoxDecoration, BoxFit, BoxShadow, Brightness, Center, Clip,
    ClipRSuperellipse, Color, DecoratedBox, DecorationPosition, FontWeight, Image, IntoWidget,
    LinearGradient, Offset, Positioned, RoundedSuperellipseBorder, ShapeDecoration, SizedBox,
    Stack, Text, TextAlign, TextStyle, WidgetRef,
};
use waft_cupertino::CupertinoActivityIndicator;

use crate::ui::components::theme::WaosTheme;

/// Apple continuous squircle corner ratio (`13.5 / 60` on iOS/macOS app icons).
const ICON_CORNER_SHARE: f64 = 0.225;

/// Deterministic top/bottom gradient pair for an app icon squircle based on its `app_id`.
fn app_icon_gradient(app_id: &str) -> (Color, Color) {
    const PALETTE: [(Color, Color); 8] = [
        (
            Color::from_argb(255, 46, 154, 255),
            Color::from_argb(255, 0, 106, 235),
        ), // Blue
        (
            Color::from_argb(255, 118, 116, 245),
            Color::from_argb(255, 76, 74, 212),
        ), // Indigo
        (
            Color::from_argb(255, 206, 114, 250),
            Color::from_argb(255, 162, 64, 224),
        ), // Purple
        (
            Color::from_argb(255, 255, 92, 124),
            Color::from_argb(255, 224, 36, 76),
        ), // Pink
        (
            Color::from_argb(255, 255, 179, 48),
            Color::from_argb(255, 236, 130, 0),
        ), // Orange
        (
            Color::from_argb(255, 68, 220, 108),
            Color::from_argb(255, 34, 176, 72),
        ), // Green
        (
            Color::from_argb(255, 76, 202, 234),
            Color::from_argb(255, 26, 158, 194),
        ), // Teal
        (
            Color::from_argb(255, 92, 112, 134),
            Color::from_argb(255, 58, 72, 90),
        ), // Slate
    ];
    let mut hash: usize = 2166136261;
    for byte in app_id.as_bytes() {
        hash ^= usize::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    PALETTE[hash % PALETTE.len()]
}

/// Builds an Apple-style continuous superellipse app icon (rendered from package `icon_bytes` when
/// provided, falling back to a deterministic vertical gradient + initial letter) with soft drop
/// shadow, hairline rim, and optional live running status dot.
pub fn app_icon_squircle(
    name: &str,
    app_id: &str,
    icon_bytes: Option<Arc<[u8]>>,
    size: f64,
    running: bool,
    theme: &WaosTheme,
) -> WidgetRef {
    app_icon_squircle_with_status(name, app_id, icon_bytes, size, running, false, theme)
}

/// Full-status app icon superellipse supporting package image artwork, running indicator dot, and
/// launching spinner overlay.
pub fn app_icon_squircle_with_status(
    name: &str,
    app_id: &str,
    icon_bytes: Option<Arc<[u8]>>,
    size: f64,
    running: bool,
    launching: bool,
    theme: &WaosTheme,
) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(size * ICON_CORNER_SHARE);

    let fill: WidgetRef = if let Some(bytes) = icon_bytes {
        DecoratedBox::new(BoxDecoration::new().color(theme.surface))
            .child(
                Image::memory(bytes)
                    .width(size)
                    .height(size)
                    .fit(BoxFit::Cover),
            )
            .into_widget()
    } else {
        let initial = name
            .chars()
            .find(|c| !c.is_whitespace())
            .or_else(|| app_id.chars().next())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "A".to_owned());
        let (top_color, bottom_color) = app_icon_gradient(app_id);
        let gradient = LinearGradient::new(vec![top_color, bottom_color])
            .begin(AlignmentGeometry::Alignment(Alignment::TOP_CENTER))
            .end(AlignmentGeometry::Alignment(Alignment::BOTTOM_CENTER));
        let glyph = Center::new().child(
            Text::new(initial)
                .style(
                    TextStyle::new()
                        .color(Color::from_argb(255, 255, 255, 255))
                        .font_size((size * 0.44).round())
                        .font_weight(FontWeight::W600)
                        .letter_spacing(0.0),
                )
                .text_align(TextAlign::Center),
        );
        DecoratedBox::new(BoxDecoration::new().gradient(gradient))
            .child(SizedBox::new().width(size).height(size).child(glyph))
            .into_widget()
    };

    let artwork: WidgetRef = if launching {
        SizedBox::new()
            .width(size)
            .height(size)
            .child(Stack::new().children(vec![
                fill,
                DecoratedBox::new(BoxDecoration::new().color(Color::from_argb(115, 0, 0, 0)))
                    .child(
                        Center::new().child(
                            CupertinoActivityIndicator::new()
                                .color(Color::from_argb(255, 255, 255, 255)),
                        ),
                    )
                    .into_widget(),
            ]))
            .into_widget()
    } else {
        fill
    };

    let rim_color = match theme.brightness {
        Brightness::Dark => Color::from_argb(46, 255, 255, 255),
        Brightness::Light => Color::from_argb(28, 0, 0, 0),
    };
    let rim_edge = BorderSide::new(
        rim_color,
        0.5,
        BorderStyle::Solid,
        BorderSide::STROKE_ALIGN_INSIDE,
    );
    let clipped = ClipRSuperellipse::new()
        .border_radius(corners)
        .child(artwork);
    let rimmed = DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
        rim_edge,
        Some(corners),
    )))
    .position(DecorationPosition::Foreground)
    .child(clipped);

    let shadow = BoxShadow::new(
        Color::from_argb(46, 0, 0, 0),
        Offset::new(0.0, size * 0.03),
        size * 0.09,
        0.0,
        BlurStyle::Normal,
    );
    let shadowed = DecoratedBox::new(
        ShapeDecoration::new(RoundedSuperellipseBorder::new(
            BorderSide::NONE,
            Some(corners),
        ))
        .shadows(vec![shadow]),
    )
    .child(rimmed);

    if !running {
        return shadowed.into_widget();
    }

    let dot_size = (size * 0.19).clamp(8.0, 11.0);
    let dot = DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.success)
            .border_radius(BorderRadius::circular(dot_size / 2.0))
            .border(Border::all(
                theme.canvas_bg,
                2.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_OUTSIDE,
            )),
    )
    .child(SizedBox::new().width(dot_size).height(dot_size));

    SizedBox::new()
        .width(size)
        .height(size)
        .child(Stack::new().clip_behavior(Clip::None).children(vec![
            shadowed.into_widget(),
            Positioned::new(dot).right(-1.0).bottom(-1.0).into_widget(),
        ]))
        .into_widget()
}
