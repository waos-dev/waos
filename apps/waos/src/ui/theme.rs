//! WaOS unified Cupertino-based design tokens and shared shell primitives.
//!
//! Neutral, restrained OS chrome that feels native both as a desktop floating launcher and inside
//! the mobile Safari-style Deck, following the host's light/dark `Brightness`.

use waft::{
    Alignment, Border, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration,
    Brightness, Clip, ClipRRect, Color, DecoratedBox, EdgeInsets, FontWeight, IntoWidget, Padding,
    Positioned, SizedBox, Stack, Text, TextAlign, TextOverflow, TextStyle, WidgetRef,
};

pub const RADIUS_CARD: f64 = 18.0;
pub const RADIUS_PILL: f64 = 22.0;
pub const RADIUS_ICON: f64 = 15.0;
pub const RADIUS_BUTTON: f64 = 10.0;

/// Semantic color tokens for WaOS shell chrome.
#[derive(Clone, Copy, Debug)]
pub struct WaosTheme {
    pub brightness: Brightness,
    pub canvas_bg: Color,
    pub overview_bg: Color,
    pub surface: Color,
    pub surface_elevated: Color,
    pub pill_bg: Color,
    pub border: Color,
    pub border_subtle: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_tertiary: Color,
    pub accent: Color,
    pub success: Color,
    pub danger: Color,
    pub danger_bg: Color,
    pub scrim: Color,
}

impl WaosTheme {
    pub fn of(brightness: Brightness) -> Self {
        match brightness {
            Brightness::Dark => Self {
                brightness,
                canvas_bg: Color::from_argb(255, 20, 21, 24),
                overview_bg: Color::from_argb(255, 14, 15, 18),
                surface: Color::from_argb(255, 30, 32, 37),
                surface_elevated: Color::from_argb(255, 42, 44, 51),
                pill_bg: Color::from_argb(235, 38, 40, 46),
                border: Color::from_argb(255, 62, 65, 74),
                border_subtle: Color::from_argb(120, 255, 255, 255),
                text_primary: Color::from_argb(255, 244, 246, 250),
                text_secondary: Color::from_argb(255, 160, 166, 178),
                text_tertiary: Color::from_argb(255, 114, 120, 132),
                accent: Color::from_argb(255, 10, 132, 255),
                success: Color::from_argb(255, 48, 209, 88),
                danger: Color::from_argb(255, 255, 69, 58),
                danger_bg: Color::from_argb(255, 64, 26, 28),
                scrim: Color::from_argb(160, 0, 0, 0),
            },
            Brightness::Light => Self {
                brightness,
                canvas_bg: Color::from_argb(255, 244, 245, 248),
                overview_bg: Color::from_argb(255, 229, 232, 238),
                surface: Color::from_argb(255, 255, 255, 255),
                surface_elevated: Color::from_argb(255, 248, 249, 252),
                pill_bg: Color::from_argb(240, 255, 255, 255),
                border: Color::from_argb(255, 214, 218, 226),
                border_subtle: Color::from_argb(35, 0, 0, 0),
                text_primary: Color::from_argb(255, 24, 26, 31),
                text_secondary: Color::from_argb(255, 102, 108, 120),
                text_tertiary: Color::from_argb(255, 148, 154, 166),
                accent: Color::from_argb(255, 0, 122, 255),
                success: Color::from_argb(255, 40, 184, 78),
                danger: Color::from_argb(255, 229, 57, 53),
                danger_bg: Color::from_argb(255, 255, 235, 236),
                scrim: Color::from_argb(120, 0, 0, 0),
            },
        }
    }

    pub fn dark() -> Self {
        Self::of(Brightness::Dark)
    }
}

/// Deterministic accent color for an app squircle icon based on its `app_id`.
pub fn app_accent_color(app_id: &str) -> Color {
    const PALETTE: [Color; 8] = [
        Color::from_argb(255, 10, 132, 255),  // Blue
        Color::from_argb(255, 94, 92, 230),   // Indigo
        Color::from_argb(255, 191, 90, 242),  // Purple
        Color::from_argb(255, 255, 55, 95),   // Pink
        Color::from_argb(255, 255, 159, 10),  // Orange
        Color::from_argb(255, 48, 209, 88),   // Green
        Color::from_argb(255, 100, 210, 255), // Teal
        Color::from_argb(255, 48, 176, 199),  // Cyan
    ];
    let mut hash: usize = 2166136261;
    for byte in app_id.as_bytes() {
        hash ^= usize::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    PALETTE[hash % PALETTE.len()]
}

/// Builds a rounded app icon squircle displaying the app's monogram and an optional live status dot.
pub fn app_icon_squircle(
    name: &str,
    app_id: &str,
    size: f64,
    running: bool,
    theme: &WaosTheme,
) -> WidgetRef {
    let initial = name
        .chars()
        .find(|c| !c.is_whitespace())
        .or_else(|| app_id.chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "A".to_owned());
    let radius = (size * 0.24).clamp(6.0, RADIUS_ICON);
    let bg = app_accent_color(app_id);

    let tile = ClipRRect::new()
        .border_radius(BorderRadiusGeometry::from(BorderRadius::circular(radius)))
        .child(
            DecoratedBox::new(
                BoxDecoration::new()
                    .color(bg)
                    .border_radius(BorderRadius::circular(radius)),
            )
            .child(
                SizedBox::new().width(size).height(size).child(
                    waft::Center::new().child(
                        Text::new(initial)
                            .style(
                                TextStyle::new()
                                    .color(Color::from_argb(255, 255, 255, 255))
                                    .font_size((size * 0.44).round())
                                    .font_weight(FontWeight::BOLD),
                            )
                            .text_align(TextAlign::Center),
                    ),
                ),
            ),
        );

    if !running {
        return tile.into_widget();
    }

    let dot_size = (size * 0.22).clamp(8.0, 12.0);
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
            tile.into_widget(),
            Positioned::new(dot).right(-1.0).bottom(-1.0).into_widget(),
        ]))
        .into_widget()
}

/// Compact pill-shaped button used in the Safari bottom bar and overview toolbar.
pub fn pill_badge(label: impl Into<String>, active: bool, theme: &WaosTheme) -> WidgetRef {
    let bg = if active {
        theme.accent
    } else {
        theme.surface_elevated
    };
    let fg = if active {
        Color::from_argb(255, 255, 255, 255)
    } else {
        theme.text_primary
    };
    DecoratedBox::new(
        BoxDecoration::new()
            .color(bg)
            .border_radius(BorderRadius::circular(RADIUS_PILL))
            .border(Border::all(
                theme.border,
                1.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            )),
    )
    .child(
        Padding::new(EdgeInsets::symmetric(6.0, 12.0)).child(
            Text::new(label.into())
                .style(
                    TextStyle::new()
                        .color(fg)
                        .font_size(13.0)
                        .font_weight(FontWeight::W500),
                )
                .max_lines(1)
                .overflow(TextOverflow::Ellipsis),
        ),
    )
    .into_widget()
}

/// Hairline-bordered rounded card surface.
pub fn card_box(theme: &WaosTheme, radius: f64, highlighted: bool, child: WidgetRef) -> WidgetRef {
    let border_color = if highlighted {
        theme.accent
    } else {
        theme.border
    };
    let border_width = if highlighted { 2.0 } else { 1.0 };
    ClipRRect::new()
        .border_radius(BorderRadiusGeometry::from(BorderRadius::circular(radius)))
        .child(
            DecoratedBox::new(
                BoxDecoration::new()
                    .color(theme.surface)
                    .border_radius(BorderRadius::circular(radius))
                    .border(Border::all(
                        border_color,
                        border_width,
                        BorderStyle::Solid,
                        BorderSide::STROKE_ALIGN_INSIDE,
                    )),
            )
            .child(child),
        )
        .into_widget()
}

/// Centered dimmed backdrop holding a modal dialog card (used for in-window permission prompts).
pub fn modal_scrim(theme: &WaosTheme, dialog: WidgetRef) -> WidgetRef {
    DecoratedBox::new(BoxDecoration::new().color(theme.scrim))
        .child(
            waft::Align::new()
                .alignment(waft::AlignmentGeometry::Alignment(Alignment::CENTER))
                .child(Padding::new(EdgeInsets::all(20.0)).child(dialog)),
        )
        .into_widget()
}
