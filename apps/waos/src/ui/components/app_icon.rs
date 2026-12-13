//! Apple continuous-superellipse app icon artwork with classic iOS/macOS blueprint placeholder
//! geometry for iconless packages, running status dot, and launching spinner overlay.

use std::any::Any;
use std::sync::Arc;

use waft::ui::{FillRule, PaintStyle, PathBuilder, rrect_radii_elliptical};
use waft::{
    Alignment, AlignmentGeometry, App, BlurStyle, Border, BorderRadius, BorderRadiusGeometry,
    BorderSide, BorderStyle, BoxDecoration, BoxFit, BoxShadow, Brightness, Canvas, Center, Clip,
    ClipRSuperellipse, Color, CustomPaint, CustomPainter, DecoratedBox, DecorationPosition, Image,
    IntoWidget, LinearGradient, Offset, Paint, Positioned, RRect, Radius, Rect,
    RoundedSuperellipseBorder, ShapeDecoration, Size, SizedBox, Stack, Stroke, WidgetRef,
};
use waft_cupertino::CupertinoActivityIndicator;

use crate::ui::components::theme::WaosTheme;

/// Apple continuous squircle corner ratio (`13.5 / 60` on iOS/macOS app icons).
const ICON_CORNER_SHARE: f64 = 0.225;

/// Vector painter rendering the classic Apple iOS/macOS blueprint default app icon grid
/// (concentric keyline circles, central rounded keyline square, 45° diagonals, and orthogonal
/// drafting lines) crisp at any logical size and Retina scale.
struct BlueprintIconPainter {
    brightness: Brightness,
}

impl BlueprintIconPainter {
    fn stroke_paint(color: Color, width: f64) -> Paint {
        let mut paint = Paint::from_color(color.into());
        paint.style = PaintStyle::Stroke(Stroke::new(width as f32));
        paint
    }

    fn line(canvas: &mut Canvas, a: Offset, b: Offset, paint: &Paint) {
        let mut path = PathBuilder::new();
        path.move_to(a);
        path.line_to(b);
        canvas.draw_path(&path.build(), FillRule::NonZero, paint);
    }

    fn circle(canvas: &mut Canvas, center: Offset, radius: f64, paint: &Paint) {
        let rect = Rect::from_ltwh(
            center.dx() - radius,
            center.dy() - radius,
            radius * 2.0,
            radius * 2.0,
        );
        let r = radius as f32;
        canvas.draw_rrect_radii_elliptical(rect, [[r, r]; 4], paint);
    }

    fn rounded_square(canvas: &mut Canvas, center: Offset, side: f64, radius: f64, paint: &Paint) {
        let half = side / 2.0;
        let rrect = RRect::from_rect_and_radius(
            Rect::from_ltwh(center.dx() - half, center.dy() - half, side, side),
            Radius::circular(radius),
        );
        canvas.draw_rrect_radii_elliptical(
            rrect.outer_rect(),
            rrect_radii_elliptical(rrect),
            paint,
        );
    }
}

impl CustomPainter for BlueprintIconPainter {
    fn paint(&self, _app: &mut App, canvas: &mut Canvas, size: Size) {
        let w = size.width();
        let h = size.height();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = w.min(h);
        let cx = w / 2.0;
        let cy = h / 2.0;
        let center = Offset::new(cx, cy);

        let (fine_color, keyline_color, wash_color) = match self.brightness {
            Brightness::Light => (
                Color::from_argb(64, 118, 148, 192),
                Color::from_argb(122, 86, 126, 184),
                Color::from_argb(18, 90, 140, 212),
            ),
            Brightness::Dark => (
                Color::from_argb(54, 130, 172, 232),
                Color::from_argb(114, 150, 194, 248),
                Color::from_argb(22, 120, 170, 242),
            ),
        };

        let fine_width = (s * 0.014).clamp(0.55, 0.95);
        let keyline_width = (s * 0.017).clamp(0.7, 1.15);
        let fine = Self::stroke_paint(fine_color, fine_width);
        let keyline = Self::stroke_paint(keyline_color, keyline_width);
        let wash = Paint::from_color(wash_color.into());

        // Soft blueprint circular tint wash inside the main template circle.
        Self::circle(canvas, center, s * 0.395, &wash);

        // 45° diagonals spanning corner to corner.
        Self::line(canvas, Offset::new(0.0, 0.0), Offset::new(w, h), &fine);
        Self::line(canvas, Offset::new(w, 0.0), Offset::new(0.0, h), &fine);

        // Orthogonal center crosshairs & outer golden-ratio grid lines (Apple icon template).
        let outer = s * 0.105;
        let inner = s * 0.275;
        for pos in [outer, inner, s - inner, s - outer] {
            Self::line(canvas, Offset::new(pos, 0.0), Offset::new(pos, h), &fine);
            Self::line(canvas, Offset::new(0.0, pos), Offset::new(w, pos), &fine);
        }
        Self::line(canvas, Offset::new(cx, 0.0), Offset::new(cx, h), &fine);
        Self::line(canvas, Offset::new(0.0, cy), Offset::new(w, cy), &fine);

        // Keyline concentric circles & centered rounded square (classic iOS default icon).
        Self::rounded_square(canvas, center, s * 0.62, s * 0.075, &keyline);
        Self::circle(canvas, center, s * 0.395, &keyline);
        Self::circle(canvas, center, s * 0.225, &keyline);
        Self::circle(canvas, center, s * 0.085, &fine);
    }

    fn should_repaint(&self, _app: &App, old_delegate: &dyn CustomPainter) -> bool {
        old_delegate
            .as_any()
            .downcast_ref::<Self>()
            .is_none_or(|prev| prev.brightness != self.brightness)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Builds an Apple-style continuous superellipse app icon (rendered from package `icon_bytes` when
/// provided, falling back to the vector Apple blueprint template icon) with soft drop shadow,
/// hairline rim, and optional live running status dot.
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
    _name: &str,
    _app_id: &str,
    icon_bytes: Option<Arc<[u8]>>,
    size: f64,
    running: bool,
    launching: bool,
    theme: &WaosTheme,
) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(size * ICON_CORNER_SHARE);

    let fill: WidgetRef =
        if let Some(bytes) = icon_bytes {
            DecoratedBox::new(BoxDecoration::new().color(theme.surface))
                .child(
                    Image::memory(bytes)
                        .width(size)
                        .height(size)
                        .fit(BoxFit::Cover),
                )
                .into_widget()
        } else {
            let (top_color, bottom_color) = match theme.brightness {
                Brightness::Light => (
                    Color::from_argb(255, 252, 253, 255),
                    Color::from_argb(255, 236, 242, 250),
                ),
                Brightness::Dark => (
                    Color::from_argb(255, 42, 50, 65),
                    Color::from_argb(255, 28, 34, 46),
                ),
            };
            let gradient = LinearGradient::new(vec![top_color, bottom_color])
                .begin(AlignmentGeometry::Alignment(Alignment::TOP_CENTER))
                .end(AlignmentGeometry::Alignment(Alignment::BOTTOM_CENTER));

            DecoratedBox::new(BoxDecoration::new().gradient(gradient))
                .child(CustomPaint::new().size(Size::new(size, size)).painter(
                    BlueprintIconPainter {
                        brightness: theme.brightness,
                    },
                ))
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
        Color::from_argb(38, 0, 0, 0),
        Offset::new(0.0, size * 0.03),
        size * 0.08,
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
