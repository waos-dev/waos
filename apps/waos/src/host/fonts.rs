//! Platform `FontStore` backed by `valo-fontmgr`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use valo_fontmgr::{FontManager, Slant as ValoSlant, Style as ValoStyle, Typeface};
use waos_cap_fonts::{FontError, FontFace, FontSlant, FontStore, FontStyle};

/// Host system font store backed by `valo-fontmgr` (CoreText / DirectWrite / Fontconfig).
pub struct HostFontStore {
    manager: Box<dyn FontManager>,
    file_ids: Mutex<FileIds>,
}

#[derive(Default)]
struct FileIds {
    next: u64,
    by_key: HashMap<(usize, usize), u64>,
}

impl FileIds {
    fn id_for(&mut self, bytes: &[u8]) -> u64 {
        let key = (bytes.as_ptr() as usize, bytes.len());
        *self.by_key.entry(key).or_insert_with(|| {
            self.next += 1;
            self.next
        })
    }
}

impl HostFontStore {
    pub fn platform() -> Self {
        Self {
            manager: valo_fontmgr::platform(),
            file_ids: Mutex::new(FileIds::default()),
        }
    }

    fn wrap_face(&self, face: Typeface) -> Arc<dyn FontFace> {
        let data = face.shared_data();
        let file_id = self
            .file_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .id_for((*data).as_ref());
        Arc::new(HostFontFace { face, file_id })
    }
}

impl FontStore for HostFontStore {
    fn families(&self) -> Vec<String> {
        self.manager.families()
    }

    fn family(&self, name: &str) -> Vec<Arc<dyn FontFace>> {
        self.manager
            .family(name)
            .into_iter()
            .map(|f| self.wrap_face(f))
            .collect()
    }

    fn system_font(&self, size_pt: f32, style: FontStyle) -> Option<Arc<dyn FontFace>> {
        self.manager
            .system_font(size_pt, to_valo_style(style))
            .map(|f| self.wrap_face(f))
    }

    fn match_character(
        &self,
        family: Option<&str>,
        style: FontStyle,
        locales: &[String],
        ch: char,
    ) -> Option<Arc<dyn FontFace>> {
        let locale_refs: Vec<&str> = locales.iter().map(String::as_str).collect();
        self.manager
            .match_character(family, to_valo_style(style), &locale_refs, ch)
            .map(|f| self.wrap_face(f))
    }
}

struct HostFontFace {
    face: Typeface,
    file_id: u64,
}

impl FontFace for HostFontFace {
    fn file_id(&self) -> u64 {
        self.file_id
    }

    fn family(&self) -> String {
        self.face.family().to_owned()
    }

    fn style(&self) -> FontStyle {
        from_valo_style(self.face.style())
    }

    fn index(&self) -> u32 {
        self.face.index()
    }

    fn read_file(&self) -> Result<Arc<[u8]>, FontError> {
        let data = self.face.shared_data();
        let bytes: &[u8] = (*data).as_ref();
        Ok(Arc::from(bytes))
    }
}

fn to_valo_style(s: FontStyle) -> ValoStyle {
    ValoStyle {
        weight: s.weight,
        width: s.width,
        slant: match s.slant {
            FontSlant::Upright => ValoSlant::Upright,
            FontSlant::Italic => ValoSlant::Italic,
            FontSlant::Oblique => ValoSlant::Oblique,
        },
    }
}

fn from_valo_style(s: ValoStyle) -> FontStyle {
    FontStyle {
        weight: s.weight,
        width: s.width,
        slant: match s.slant {
            ValoSlant::Upright => FontSlant::Upright,
            ValoSlant::Italic => FontSlant::Italic,
            ValoSlant::Oblique => FontSlant::Oblique,
        },
    }
}
