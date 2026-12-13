//! WaOS unified Cupertino-based design tokens.
//!
//! Neutral, restrained OS chrome that feels native both as a macOS/desktop window with unified
//! toolbar vibrancy and inside the mobile/tablet Safari-style Deck, automatically following the
//! host's Light/Dark `Brightness` via `CupertinoTheme`.

use waft::{App, Brightness, BuildContext, Color};
use waft_cupertino::CupertinoTheme;

pub const RADIUS_CARD: f64 = 18.0;
pub const RADIUS_PILL: f64 = 22.0;
pub const RADIUS_BUTTON: f64 = 8.0;
pub const RADIUS_TILE: f64 = 12.0;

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
    /// Soft translucent accent fill for Apple App Store-style tinted action pills (`Get`, `Update`).
    pub accent_tint: Color,
    pub success: Color,
    pub danger: Color,
    pub scrim: Color,
}

impl WaosTheme {
    pub fn of(brightness: Brightness) -> Self {
        match brightness {
            Brightness::Dark => Self {
                brightness,
                canvas_bg: Color::from_argb(255, 22, 23, 27),
                canvas_tint: Color::from_argb(148, 30, 31, 36),
                toolbar_tint: Color::from_argb(56, 255, 255, 255),
                overview_bg: Color::from_argb(255, 14, 15, 18),
                surface: Color::from_argb(255, 34, 36, 42),
                surface_elevated: Color::from_argb(255, 42, 44, 52),
                pill_bg: Color::from_argb(230, 42, 44, 52),
                hover_fill: Color::from_argb(24, 255, 255, 255),
                selection_fill: Color::from_argb(46, 10, 132, 255),
                divider: Color::from_argb(24, 255, 255, 255),
                border: Color::from_argb(44, 255, 255, 255),
                border_subtle: Color::from_argb(120, 255, 255, 255),
                text_primary: Color::from_argb(255, 245, 246, 250),
                text_secondary: Color::from_argb(255, 162, 168, 180),
                text_tertiary: Color::from_argb(255, 118, 124, 136),
                accent: Color::from_argb(255, 10, 132, 255),
                accent_tint: Color::from_argb(46, 10, 132, 255),
                success: Color::from_argb(255, 48, 209, 88),
                danger: Color::from_argb(255, 255, 69, 58),
                scrim: Color::from_argb(150, 0, 0, 0),
            },
            Brightness::Light => Self {
                brightness,
                canvas_bg: Color::from_argb(255, 242, 242, 247),
                canvas_tint: Color::from_argb(156, 246, 247, 250),
                toolbar_tint: Color::from_argb(84, 255, 255, 255),
                overview_bg: Color::from_argb(255, 229, 232, 238),
                surface: Color::from_argb(255, 255, 255, 255),
                surface_elevated: Color::from_argb(255, 255, 255, 255),
                pill_bg: Color::from_argb(235, 255, 255, 255),
                hover_fill: Color::from_argb(15, 0, 0, 0),
                selection_fill: Color::from_argb(30, 0, 122, 255),
                divider: Color::from_argb(18, 0, 0, 0),
                border: Color::from_argb(28, 0, 0, 0),
                border_subtle: Color::from_argb(35, 0, 0, 0),
                text_primary: Color::from_argb(255, 28, 30, 35),
                text_secondary: Color::from_argb(255, 108, 114, 126),
                text_tertiary: Color::from_argb(255, 142, 148, 160),
                accent: Color::from_argb(255, 0, 122, 255),
                accent_tint: Color::from_argb(26, 0, 122, 255),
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
