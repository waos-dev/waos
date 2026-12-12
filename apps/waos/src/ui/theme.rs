//! WaOS unified Cupertino-based design tokens and shared shell primitives.
//!
//! Neutral, restrained OS chrome that feels native both as a macOS/desktop window with unified
//! toolbar vibrancy and inside the mobile/tablet Safari-style Deck, automatically following the
//! host's Light/Dark `Brightness` via `CupertinoTheme`.

use std::rc::Rc;
use std::sync::Arc;

use waft::{
    Alignment, AlignmentGeometry, App, BlurStyle, Border, BorderRadius, BorderRadiusGeometry,
    BorderSide, BorderStyle, BoxDecoration, BoxFit, BoxShadow, Brightness, BuildContext, Center,
    Clip, ClipRSuperellipse, Color, Column, CrossAxisAlignment, DecoratedBox, DecorationPosition,
    EdgeInsets, Focus, FontWeight, Image, IntoWidget, KeyEventResult, LinearGradient, Listener,
    MainAxisSize, Offset, Padding, Positioned, RoundedSuperellipseBorder, ShapeDecoration,
    SizedBox, Stack, Text, TextAlign, TextOverflow, TextStyle, WidgetRef,
};
use waft_cupertino::{
    CupertinoActivityIndicator, CupertinoAlertDialog, CupertinoDialogAction, CupertinoTheme,
};
use waft_services::{KeyEvent, LogicalKeyboardKey};

use crate::logic::launcher::LauncherError;

pub const RADIUS_CARD: f64 = 18.0;
pub const RADIUS_PILL: f64 = 22.0;
pub const RADIUS_BUTTON: f64 = 8.0;
pub const RADIUS_TILE: f64 = 12.0;

/// Apple continuous squircle corner ratio (`13.5 / 60` on iOS/macOS app icons).
const ICON_CORNER_SHARE: f64 = 0.225;

/// Semantic color tokens for WaOS shell chrome.
#[derive(Clone, Copy, Debug)]
pub struct WaosTheme {
    pub brightness: Brightness,
    pub canvas_bg: Color,
    /// Translucent surface tint layered over native macOS vibrancy (`WindowBackground::Blurred`).
    pub canvas_tint: Color,
    /// Slightly lifted unified toolbar tint over vibrancy.
    pub toolbar_tint: Color,
    pub overview_bg: Color,
    pub surface: Color,
    pub surface_elevated: Color,
    pub pill_bg: Color,
    pub hover_fill: Color,
    pub selection_fill: Color,
    pub divider: Color,
    pub border: Color,
    pub border_subtle: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_tertiary: Color,
    pub accent: Color,
    pub success: Color,
    pub danger: Color,
    pub scrim: Color,
}

impl WaosTheme {
    pub fn of(brightness: Brightness) -> Self {
        match brightness {
            Brightness::Dark => Self {
                brightness,
                canvas_bg: Color::from_argb(255, 28, 29, 33),
                canvas_tint: Color::from_argb(148, 30, 31, 36),
                toolbar_tint: Color::from_argb(56, 255, 255, 255),
                overview_bg: Color::from_argb(255, 14, 15, 18),
                surface: Color::from_argb(255, 38, 40, 46),
                surface_elevated: Color::from_argb(255, 48, 50, 58),
                pill_bg: Color::from_argb(230, 42, 44, 52),
                hover_fill: Color::from_argb(22, 255, 255, 255),
                selection_fill: Color::from_argb(46, 10, 132, 255),
                divider: Color::from_argb(28, 255, 255, 255),
                border: Color::from_argb(48, 255, 255, 255),
                border_subtle: Color::from_argb(120, 255, 255, 255),
                text_primary: Color::from_argb(255, 245, 246, 250),
                text_secondary: Color::from_argb(255, 162, 168, 180),
                text_tertiary: Color::from_argb(255, 118, 124, 136),
                accent: Color::from_argb(255, 10, 132, 255),
                success: Color::from_argb(255, 48, 209, 88),
                danger: Color::from_argb(255, 255, 69, 58),
                scrim: Color::from_argb(150, 0, 0, 0),
            },
            Brightness::Light => Self {
                brightness,
                canvas_bg: Color::from_argb(255, 246, 247, 249),
                canvas_tint: Color::from_argb(156, 250, 251, 253),
                toolbar_tint: Color::from_argb(84, 255, 255, 255),
                overview_bg: Color::from_argb(255, 229, 232, 238),
                surface: Color::from_argb(255, 255, 255, 255),
                surface_elevated: Color::from_argb(255, 248, 249, 252),
                pill_bg: Color::from_argb(235, 255, 255, 255),
                hover_fill: Color::from_argb(14, 0, 0, 0),
                selection_fill: Color::from_argb(30, 0, 122, 255),
                divider: Color::from_argb(22, 0, 0, 0),
                border: Color::from_argb(32, 0, 0, 0),
                border_subtle: Color::from_argb(35, 0, 0, 0),
                text_primary: Color::from_argb(255, 29, 31, 36),
                text_secondary: Color::from_argb(255, 108, 114, 126),
                text_tertiary: Color::from_argb(255, 146, 152, 164),
                accent: Color::from_argb(255, 0, 122, 255),
                success: Color::from_argb(255, 40, 184, 78),
                danger: Color::from_argb(255, 229, 57, 53),
                scrim: Color::from_argb(110, 0, 0, 0),
            },
        }
    }

    /// Resolves WaOS tokens from the ambient `CupertinoTheme` / platform brightness.
    pub fn from_context(app: &mut App, context: BuildContext) -> Self {
        Self::of(CupertinoTheme::brightness_of(app, context))
    }

    pub fn dark() -> Self {
        Self::of(Brightness::Dark)
    }

    /// Surface color for a top-level shell window (translucent tint when OS vibrancy is active).
    pub fn window_surface(&self, has_vibrancy: bool) -> Color {
        if has_vibrancy {
            self.canvas_tint
        } else {
            self.canvas_bg
        }
    }
}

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

/// Centered dimmed backdrop holding a modal dialog card (used for in-window permission prompts).
pub fn modal_scrim(theme: &WaosTheme, dialog: WidgetRef) -> WidgetRef {
    DecoratedBox::new(BoxDecoration::new().color(theme.scrim))
        .child(
            waft::Align::new()
                .alignment(AlignmentGeometry::Alignment(Alignment::CENTER))
                .child(Padding::new(EdgeInsets::all(20.0)).child(dialog)),
        )
        .into_widget()
}

/// Native Cupertino alert modal used to present launch/install errors calmly without pushing down
/// the app grid or drawing loud red banners.
pub fn error_alert_modal(
    error: &LauncherError,
    theme: &WaosTheme,
    on_dismiss: Listener,
) -> WidgetRef {
    let mut content_lines: Vec<WidgetRef> = vec![
        Text::new(error.message.clone())
            .style(
                TextStyle::new()
                    .font_size(13.0)
                    .letter_spacing(0.0)
                    .color(theme.text_primary),
            )
            .text_align(TextAlign::Center)
            .into_widget(),
    ];

    if let Some(detail) = &error.detail {
        content_lines.push(
            Padding::new(EdgeInsets::only(6.0, 0.0, 0.0, 0.0))
                .child(
                    Text::new(detail.clone())
                        .style(
                            TextStyle::new()
                                .font_size(11.0)
                                .letter_spacing(0.0)
                                .color(theme.text_secondary),
                        )
                        .text_align(TextAlign::Center)
                        .max_lines(4)
                        .overflow(TextOverflow::Ellipsis),
                )
                .into_widget(),
        );
    }

    let key_dismiss = on_dismiss.clone();
    let dialog = Focus::new(
        CupertinoAlertDialog::new()
            .title(
                Text::new(error.title.clone()).style(
                    TextStyle::new()
                        .font_size(15.0)
                        .font_weight(FontWeight::W600)
                        .letter_spacing(-0.1),
                ),
            )
            .content(
                Padding::new(EdgeInsets::only(4.0, 0.0, 0.0, 0.0)).child(
                    Column::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .children(content_lines),
                ),
            )
            .actions(vec![
                CupertinoDialogAction::new(
                    Text::new("OK").style(TextStyle::new().letter_spacing(0.0)),
                )
                .on_pressed(on_dismiss)
                .is_default_action(true)
                .into_widget(),
            ]),
    )
    .autofocus(true)
    .on_key_event(Rc::new(move |app, _node, event| match event {
        KeyEvent::Down(_)
            if matches!(
                event.logical_key(),
                LogicalKeyboardKey::ENTER | LogicalKeyboardKey::ESCAPE
            ) =>
        {
            key_dismiss.call(app);
            KeyEventResult::Handled
        }
        _ => KeyEventResult::Ignored,
    }))
    .into_widget();

    modal_scrim(theme, dialog)
}
