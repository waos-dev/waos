//! WIT bridge for `waos:fonts/store@0.1.0`, gated by `/svc/fonts`.

use std::sync::Arc;

use waos_cap_fonts::{CAP_FONTS, FontFace, FontSlant, FontStyle, FontsHandle};
use waos_kernel::{Namespace, ProcessEnv};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::StoreContextMut;
use wasmtime::component::{
    Access, Destination, HasData, Linker, Resource, ResourceTable, StreamProducer, StreamReader,
    StreamResult, VecBuffer,
};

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
                import waos:fonts/store@0.1.0;
            }
        ",
        path: ["wit/waos-fonts"],
        imports: {
            "waos:fonts/store.[method]typeface.open-stream": store | trappable,
            default: trappable,
        },
        with: {
            "waos:fonts/store.typeface": super::TypefaceEntry,
        },
    });
}

use bindings::waos::fonts::store;

pub struct FontsBridge;

impl Interface for FontsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        store::add_to_linker::<_, FontsHost>(linker, |wp| FontsView(wp))
    }
}

fn get_fonts(wp: &WasmProcess) -> Option<Arc<FontsHandle>> {
    wp.process()
        .namespace()
        .get::<FontsHandle>(&Namespace::service_path(CAP_FONTS))
}

impl store::Host for FontsView<'_> {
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
        style: store::Style,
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
        style: store::Style,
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

impl store::HostTypeface for FontsView<'_> {
    fn family(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<String> {
        Ok(self.0.state_mut::<FontsTable>().0.get(&face)?.0.family())
    }

    fn style(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<store::Style> {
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

    fn drop(&mut self, face: Resource<TypefaceEntry>) -> wasmtime::Result<()> {
        self.0.state_mut::<FontsTable>().0.delete(face)?;
        Ok(())
    }
}

impl<T: Send + 'static> store::HostTypefaceWithStore<T> for FontsHost {
    fn open_stream(
        mut access: Access<'_, T, Self>,
        face: Resource<TypefaceEntry>,
    ) -> wasmtime::Result<Result<store::FontFile, String>> {
        let face = {
            let wp = access.get().0;
            wp.state_mut::<FontsTable>().0.get(&face)?.0.clone()
        };
        let data = match face.read_file() {
            Ok(bytes) => bytes,
            Err(err) => return Ok(Err(err.to_string())),
        };
        let length = data.len() as u64;
        let index = face.index();
        let stream = StreamReader::new(&mut access, BytesStream { data, offset: 0 })?;
        Ok(Ok(store::FontFile {
            data: stream,
            length,
            index,
        }))
    }
}

struct BytesStream {
    data: Arc<[u8]>,
    offset: usize,
}

impl<D: Send> StreamProducer<D> for BytesStream {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _store: StoreContextMut<'a, D>,
        mut finish: Destination<'a, Self::Item, Self::Buffer>,
        _finish_when_empty: bool,
    ) -> std::task::Poll<wasmtime::Result<StreamResult>> {
        const CHUNK: usize = 64 * 1024;
        if self.offset >= self.data.len() {
            return std::task::Poll::Ready(Ok(StreamResult::Dropped));
        }
        let end = (self.offset + CHUNK).min(self.data.len());
        let chunk = self.data[self.offset..end].to_vec();
        self.offset = end;
        finish.set_buffer(chunk.into());
        std::task::Poll::Ready(Ok(StreamResult::Completed))
    }
}

fn from_wit_style(s: store::Style) -> FontStyle {
    FontStyle {
        weight: s.weight,
        width: s.width,
        slant: match s.slant {
            store::Slant::Upright => FontSlant::Upright,
            store::Slant::Italic => FontSlant::Italic,
            store::Slant::Oblique => FontSlant::Oblique,
        },
    }
}

fn to_wit_style(s: FontStyle) -> store::Style {
    store::Style {
        weight: s.weight,
        width: s.width,
        slant: match s.slant {
            FontSlant::Upright => store::Slant::Upright,
            FontSlant::Italic => store::Slant::Italic,
            FontSlant::Oblique => store::Slant::Oblique,
        },
    }
}
