//! WIT bridge for `wasdk:fonts/fonts@0.1.0`, gated by `/svc/fonts`.

use std::sync::Arc;

use waos_cap_fonts::{CAP_FONTS, FontFace, FontSlant, FontStyle, FontsHandle};
use waos_kernel::{Namespace, ProcessEnv};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

/// Binds a `FontsHandle` capability at `/svc/fonts`.
pub fn with_fonts(env: ProcessEnv, fonts: Arc<FontsHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_FONTS), fonts)
}

#[derive(Default)]
struct FontsTable(ResourceTable);

pub struct TypefaceEntry(Arc<dyn FontFace>);

struct FontsHost;

impl HasData for FontsHost {
    type Data<'a> = FontsView<'a>;
}

struct FontsView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:fonts-host;
            world host {
                import wasdk:fonts/fonts@0.1.0;
            }
        ",
        path: ["wit/wasdk-fonts"],
        imports: {
            default: trappable,
        },
        with: {
            "wasdk:fonts/fonts.typeface": super::TypefaceEntry,
        },
    });
}

use bindings::wasdk::fonts::fonts;

pub struct FontsBridge;

impl Interface for FontsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fonts::add_to_linker::<_, FontsHost>(linker, |wp| FontsView(wp))
    }
}

fn get_fonts(wp: &WasmProcess) -> Option<Arc<FontsHandle>> {
    wp.process()
        .namespace()
        .get::<FontsHandle>(&Namespace::service_path(CAP_FONTS))
}

impl fonts::Host for FontsView<'_> {
    fn families(&mut self) -> wasmtime::Result<Vec<String>> {
        let Some(fonts) = get_fonts(self.0) else {
            return Ok(Vec::new());
        };
        Ok(fonts.families().unwrap_or_default())
    }

    fn family(&mut self, name: String) -> wasmtime::Result<Vec<Resource<TypefaceEntry>>> {
        let Some(fonts) = get_fonts(self.0) else {
            return Ok(Vec::new());
        };
        let faces = fonts.family(&name).unwrap_or_default();
        let table = &mut self.0.state_mut::<FontsTable>().0;
        let mut out = Vec::with_capacity(faces.len());
        for face in faces {
            out.push(table.push(TypefaceEntry(face))?);
        }
        Ok(out)
    }

    fn system_font(
        &mut self,
        size: f32,
        style: fonts::Style,
    ) -> wasmtime::Result<Option<Resource<TypefaceEntry>>> {
        let Some(fonts) = get_fonts(self.0) else {
            return Ok(None);
        };
        let face = fonts
            .system_font(size, from_wit_style(style))
            .ok()
            .flatten();
        match face {
            Some(face) => Ok(Some(
                self.0
                    .state_mut::<FontsTable>()
                    .0
                    .push(TypefaceEntry(face))?,
            )),
            None => Ok(None),
        }
    }

    fn match_character(
        &mut self,
        family: Option<String>,
        style: fonts::Style,
        locales: Vec<String>,
        ch: char,
    ) -> wasmtime::Result<Option<Resource<TypefaceEntry>>> {
        let Some(fonts) = get_fonts(self.0) else {
            return Ok(None);
        };
        let face = fonts
            .match_character(family.as_deref(), from_wit_style(style), &locales, ch)
            .ok()
            .flatten();
        match face {
            Some(face) => Ok(Some(
                self.0
                    .state_mut::<FontsTable>()
                    .0
                    .push(TypefaceEntry(face))?,
            )),
            None => Ok(None),
        }
    }
}

impl fonts::HostTypeface for FontsView<'_> {
    fn family(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<String> {
        Ok(self.0.state_mut::<FontsTable>().0.get(&face)?.0.family())
    }

    fn style(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<fonts::Style> {
        Ok(to_wit_style(
            self.0.state_mut::<FontsTable>().0.get(&face)?.0.style(),
        ))
    }

    fn file_id(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<u64> {
        Ok(self.0.state_mut::<FontsTable>().0.get(&face)?.0.file_id())
    }

    fn index(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<u32> {
        Ok(self.0.state_mut::<FontsTable>().0.get(&face)?.0.index())
    }

    fn read_bytes(
        &mut self,
        face: Resource<TypefaceEntry>,
    ) -> wasmtime::Result<Result<Vec<u8>, String>> {
        let face = self.0.state_mut::<FontsTable>().0.get(&face)?.0.clone();
        Ok(face
            .read_file()
            .map(|b| b.to_vec())
            .map_err(|e| e.to_string()))
    }

    fn drop(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<()> {
        self.0.state_mut::<FontsTable>().0.delete(face)?;
        Ok(())
    }
}

fn from_wit_style(s: fonts::Style) -> FontStyle {
    FontStyle {
        weight: s.weight,
        width: s.width,
        slant: match s.slant {
            fonts::Slant::Upright => FontSlant::Upright,
            fonts::Slant::Italic => FontSlant::Italic,
            fonts::Slant::Oblique => FontSlant::Oblique,
        },
    }
}

fn to_wit_style(s: FontStyle) -> fonts::Style {
    fonts::Style {
        weight: s.weight,
        width: s.width,
        slant: match s.slant {
            FontSlant::Upright => fonts::Slant::Upright,
            FontSlant::Italic => fonts::Slant::Italic,
            FontSlant::Oblique => fonts::Slant::Oblique,
        },
    }
}
