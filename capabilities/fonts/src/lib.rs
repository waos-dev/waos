//! Runner-agnostic system font lookup capability (`waos-cap-fonts`).
//!
//! Zero Wasmtime, zero WIT, and zero platform font-engine dependencies:
//! - `FontStore` / `FontFace`: read-only system font lookup & lazy file-bytes access.
//! - `FontsHandle`: live-revocable capability handle bound at `/svc/fonts`.
//! - `FontsProvider`: `CapabilityProvider` granting `FontsHandle`.
//! - `SimulatedFontStore`: in-memory test double for headless tests.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};

/// Permission capability identifier for system font lookup (`/svc/fonts`).
pub const CAP_FONTS: &str = "fonts";

/// Font slant within a family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontSlant {
    #[default]
    Upright,
    Italic,
    Oblique,
}

/// CSS-style font attributes used for matching faces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontStyle {
    /// CSS weight (conventionally 100..=900; 400 is regular).
    pub weight: u16,
    /// CSS width percentage (100.0 is normal).
    pub width: f32,
    pub slant: FontSlant,
}

impl Default for FontStyle {
    fn default() -> Self {
        Self {
            weight: 400,
            width: 100.0,
            slant: FontSlant::Upright,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontError {
    Revoked,
    Io(String),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FontError::Revoked => f.write_str("fonts capability revoked"),
            FontError::Io(msg) => write!(f, "font read error: {msg}"),
        }
    }
}

impl std::error::Error for FontError {}

/// One face inside a font file.
pub trait FontFace: Send + Sync + 'static {
    /// Stable opaque id of the underlying font file (shared by all faces in a collection).
    fn file_id(&self) -> u64;

    /// Family name reported by the platform.
    fn family(&self) -> String;

    /// Style attributes of this face.
    fn style(&self) -> FontStyle;

    /// Face index inside the font file (0 for single-face files).
    fn index(&self) -> u32;

    /// Reads the complete font file bytes lazily.
    fn read_file(&self) -> Result<Arc<[u8]>, FontError>;
}

/// Underlying system font store (platform font manager or `SimulatedFontStore`).
pub trait FontStore: Send + Sync + 'static {
    /// All known family names.
    fn families(&self) -> Vec<String>;

    /// All faces belonging to `name`.
    fn family(&self, name: &str) -> Vec<Arc<dyn FontFace>>;

    /// Platform UI font at `size_pt` nearest `style`.
    fn system_font(&self, size_pt: f32, style: FontStyle) -> Option<Arc<dyn FontFace>>;

    /// Fallback face covering `ch`, preferring `locales`, then `family`, then `style`.
    fn match_character(
        &self,
        family: Option<&str>,
        style: FontStyle,
        locales: &[String],
        ch: char,
    ) -> Option<Arc<dyn FontFace>>;
}

/// Live-revocable capability handle to a [`FontStore`], bound at `/svc/fonts`.
#[derive(Clone)]
pub struct FontsHandle {
    store: Arc<dyn FontStore>,
    revoke: RevokeToken,
}

impl FontsHandle {
    pub fn new(store: Arc<dyn FontStore>, revoke: RevokeToken) -> Self {
        Self { store, revoke }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    fn check_live(&self) -> Result<(), FontError> {
        if self.revoke.is_revoked() {
            Err(FontError::Revoked)
        } else {
            Ok(())
        }
    }

    pub fn families(&self) -> Result<Vec<String>, FontError> {
        self.check_live()?;
        Ok(self.store.families())
    }

    pub fn family(&self, name: &str) -> Result<Vec<Arc<dyn FontFace>>, FontError> {
        self.check_live()?;
        Ok(self.store.family(name))
    }

    pub fn system_font(
        &self,
        size_pt: f32,
        style: FontStyle,
    ) -> Result<Option<Arc<dyn FontFace>>, FontError> {
        self.check_live()?;
        Ok(self.store.system_font(size_pt, style))
    }

    pub fn match_character(
        &self,
        family: Option<&str>,
        style: FontStyle,
        locales: &[String],
        ch: char,
    ) -> Result<Option<Arc<dyn FontFace>>, FontError> {
        self.check_live()?;
        Ok(self.store.match_character(family, style, locales, ch))
    }
}

/// `CapabilityProvider` that grants a live-revocable `FontsHandle` at `/svc/fonts`.
pub struct FontsProvider {
    store: Arc<dyn FontStore>,
}

impl FontsProvider {
    pub fn new(store: Arc<dyn FontStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl CapabilityProvider for FontsProvider {
    fn capability(&self) -> &str {
        CAP_FONTS
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(FontsHandle::new(self.store.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_FONTS), handle)
            .with_revoke(gate))
    }
}

/// In-memory font face for tests.
#[derive(Clone)]
pub struct SimulatedFontFace {
    pub file_id: u64,
    pub family: String,
    pub style: FontStyle,
    pub index: u32,
    pub data: Arc<[u8]>,
}

impl FontFace for SimulatedFontFace {
    fn file_id(&self) -> u64 {
        self.file_id
    }

    fn family(&self) -> String {
        self.family.clone()
    }

    fn style(&self) -> FontStyle {
        self.style
    }

    fn index(&self) -> u32 {
        self.index
    }

    fn read_file(&self) -> Result<Arc<[u8]>, FontError> {
        Ok(self.data.clone())
    }
}

/// Deterministic in-memory `FontStore` for headless tests.
#[derive(Default)]
pub struct SimulatedFontStore {
    faces: Vec<Arc<SimulatedFontFace>>,
}

impl SimulatedFontStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_face(mut self, face: SimulatedFontFace) -> Self {
        self.faces.push(Arc::new(face));
        self
    }
}

impl FontStore for SimulatedFontStore {
    fn families(&self) -> Vec<String> {
        let mut names = Vec::new();
        for f in &self.faces {
            if !names.contains(&f.family) {
                names.push(f.family.clone());
            }
        }
        names
    }

    fn family(&self, name: &str) -> Vec<Arc<dyn FontFace>> {
        self.faces
            .iter()
            .filter(|f| f.family == name)
            .map(|f| f.clone() as Arc<dyn FontFace>)
            .collect()
    }

    fn system_font(&self, _size_pt: f32, _style: FontStyle) -> Option<Arc<dyn FontFace>> {
        self.faces.first().map(|f| f.clone() as Arc<dyn FontFace>)
    }

    fn match_character(
        &self,
        family: Option<&str>,
        _style: FontStyle,
        _locales: &[String],
        _ch: char,
    ) -> Option<Arc<dyn FontFace>> {
        if let Some(name) = family
            && let Some(face) = self.faces.iter().find(|f| f.family == name)
        {
            return Some(face.clone() as Arc<dyn FontFace>);
        }
        self.faces.first().map(|f| f.clone() as Arc<dyn FontFace>)
    }
}
