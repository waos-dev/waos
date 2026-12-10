//! GPUI `PlatformTextSystem` over `gpui_wgpu::CosmicTextSystem` + `wasdk::fonts`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, OnceLock};

use anyhow::Result;
use gpui::{
    Bounds, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId, LineLayout, Pixels,
    PlatformTextSystem, RenderGlyphParams, Size, TextRenderingMode,
};
use gpui_wgpu::CosmicTextSystem;
use wasdk::fonts::{self, Slant, Style, Typeface};

const SYSTEM_FONT_SIZE: f32 = 13.0;
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

const REGULAR: Style = Style {
    weight: 400,
    width: 100.0,
    slant: Slant::Upright,
};

pub(crate) struct WasdkTextSystem {
    cosmic: CosmicTextSystem,
    system_family: OnceLock<String>,
    read: Mutex<LoadedFonts>,
}

#[derive(Default)]
struct LoadedFonts {
    files: HashSet<u64>,
    families: HashSet<String>,
    characters: HashSet<char>,
}

impl WasdkTextSystem {
    pub(crate) fn new() -> Self {
        Self {
            cosmic: CosmicTextSystem::new_without_system_fonts(""),
            system_family: OnceLock::new(),
            read: Mutex::new(LoadedFonts::default()),
        }
    }

    fn system_family(&self) -> &str {
        self.system_family.get_or_init(|| {
            let Some(face) = fonts::system_font(SYSTEM_FONT_SIZE, REGULAR) else {
                return String::new();
            };
            let before = self.cosmic.all_font_names();
            self.add_face(&mut self.lock(), &face);
            self.cosmic
                .all_font_names()
                .into_iter()
                .find(|name| !before.contains(name))
                .unwrap_or_else(|| face.family())
        })
    }

    fn ensure_family(&self, family: &str) {
        let mut loaded = self.lock();
        if !loaded.families.insert(family.to_owned()) {
            return;
        }
        for face in fonts::family(family) {
            self.add_face(&mut loaded, &face);
        }
    }

    fn ensure_character(&self, ch: char) -> bool {
        let mut loaded = self.lock();
        if !loaded.characters.insert(ch) {
            return false;
        }
        let Some(face) = fonts::match_character(None, REGULAR, &[], ch) else {
            return false;
        };
        self.add_face(&mut loaded, &face)
    }

    fn add_face(&self, loaded: &mut LoadedFonts, face: &Typeface) -> bool {
        if !loaded.files.insert(face.file_id()) {
            return false;
        }
        let Ok(bytes) = face.read_bytes() else {
            return false;
        };
        if bytes.is_empty() {
            return false;
        }
        let _ = self.cosmic.add_fonts(vec![Cow::Owned(bytes)]);
        true
    }

    fn lock(&self) -> MutexGuard<'_, LoadedFonts> {
        self.read.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl PlatformTextSystem for WasdkTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.cosmic.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        let mut names = self.cosmic.all_font_names();
        for family in fonts::families() {
            if !names.contains(&family) {
                names.push(family);
            }
        }
        names
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let family = if font.family.as_ref() == SYSTEM_UI_FONT {
            self.system_family().to_owned()
        } else {
            self.ensure_family(font.family.as_ref());
            font.family.to_string()
        };
        let mut resolved = font.clone();
        if !family.is_empty() {
            resolved.family = family.into();
        }
        self.cosmic.font_id(&resolved)
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        self.cosmic.font_metrics(font_id)
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        self.cosmic.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.cosmic.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.cosmic.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.cosmic.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.cosmic.rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let mut loaded_any = false;
        for ch in text.chars() {
            if !ch.is_ascii() && self.ensure_character(ch) {
                loaded_any = true;
            }
        }
        let _ = loaded_any;
        self.cosmic.layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        self.cosmic.recommended_rendering_mode(font_id, font_size)
    }
}
