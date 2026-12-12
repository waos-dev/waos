//! `valo::FontSource` backed by `wasdk::fonts` (`read_bytes` + cached `Font::instances_from_data`).

use std::collections::HashMap;
use std::sync::Arc;

use valo::{Font, FontAttrs, FontSource, match_style};
use wasdk::fonts::{self, Slant, Style, Typeface};
use wasdk::system;

use crate::system::language_tags;

const CUPERTINO_TEXT: &str = "CupertinoSystemText";
const CUPERTINO_DISPLAY: &str = "CupertinoSystemDisplay";
const TEXT_SIZE: f32 = 17.0;
const DISPLAY_SIZE: f32 = 29.0;

#[derive(Default)]
pub(crate) struct ProgramFonts {
    files: HashMap<u64, Arc<Vec<u8>>>,
    faces: HashMap<(u64, u32), Vec<Font>>,
}

impl ProgramFonts {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn system_family(&mut self, size: f32) -> Vec<Font> {
        let mut family: Vec<Font> = Vec::new();
        for weight in (100..=900).step_by(100) {
            let attrs = FontAttrs {
                weight,
                ..FontAttrs::default()
            };
            let Some(typeface) = fonts::system_font(size, style_of(attrs)) else {
                continue;
            };
            let Some(font) = self.nearest_instance(&typeface, attrs) else {
                continue;
            };
            if !family.iter().any(|known| known.attrs() == font.attrs()) {
                family.push(font);
            }
        }
        family
    }

    fn named_family(&mut self, name: &str) -> Vec<Font> {
        fonts::family(name)
            .iter()
            .flat_map(|typeface| self.instances(typeface).to_vec())
            .collect()
    }

    fn nearest_instance(&mut self, typeface: &Typeface, attrs: FontAttrs) -> Option<Font> {
        match_style(self.instances(typeface), attrs).cloned()
    }

    fn instances(&mut self, typeface: &Typeface) -> &[Font] {
        let file_id = typeface.file_id();
        let index = typeface.index();
        if !self.faces.contains_key(&(file_id, index)) {
            let bytes = self.file_bytes(file_id, typeface);
            let parsed = bytes
                .map(|data| Font::instances_from_data(data, index))
                .unwrap_or_default();
            self.faces.insert((file_id, index), parsed);
        }
        self.faces
            .get(&(file_id, index))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn file_bytes(&mut self, file_id: u64, typeface: &Typeface) -> Option<Arc<Vec<u8>>> {
        if let Some(existing) = self.files.get(&file_id) {
            return Some(Arc::clone(existing));
        }
        let raw = typeface.read_bytes().ok()?;
        let data = Arc::new(raw);
        self.files.insert(file_id, Arc::clone(&data));
        Some(data)
    }
}

impl FontSource for ProgramFonts {
    fn family(&mut self, name: &str) -> Vec<Font> {
        match name {
            CUPERTINO_TEXT => self.system_family(TEXT_SIZE),
            CUPERTINO_DISPLAY => self.system_family(DISPLAY_SIZE),
            _ => self.named_family(name),
        }
    }

    fn face_for_codepoint(&mut self, codepoint: char, attrs: FontAttrs) -> Option<Font> {
        let locales = language_tags(system::locales());
        let typeface = fonts::match_character(None, style_of(attrs), &locales, codepoint)?;
        self.nearest_instance(&typeface, attrs)
            .filter(|font| font.covers(codepoint))
    }
}

fn style_of(attrs: FontAttrs) -> Style {
    Style {
        weight: attrs.weight,
        width: attrs.stretch / 100.0,
        slant: if attrs.italic {
            Slant::Italic
        } else {
            Slant::Upright
        },
    }
}
