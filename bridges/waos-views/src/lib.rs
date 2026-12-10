//! WIT bridge for `waos:views/display@0.1.0`.

use std::sync::Arc;

use waos_bridge_waos_kernel::HandleRep;
use waos_cap_views::{
    CAP_VIEWS_DISPLAY, DisplayHandle, KeyEvent, Point, PointerEvent, PointerPhase, Rect, ScreenId,
    ScreenInfo, Size, ViewConfig, ViewEvent, ViewHandle, ViewMetrics, WindowConfig, WindowHandle,
};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker, Resource, ResourceTable};

/// Binds a `DisplayHandle` capability at `/svc/views.display`.
pub fn with_display(env: ProcessEnv, display: Arc<DisplayHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_VIEWS_DISPLAY), display)
}

#[derive(Default)]
struct ViewsTable(ResourceTable);

pub type ViewObject = Arc<ViewHandle>;
pub type WindowObject = Arc<WindowHandle>;

pub struct ViewsHost;

impl HasData for ViewsHost {
    type Data<'a> = ViewsView<'a>;
}

pub struct ViewsView<'a>(&'a mut WasmProcess);

impl ViewsView<'_> {
    fn get_handle<T: Send + Sync + 'static>(
        &self,
        res: &Resource<Arc<T>>,
    ) -> wasmtime::Result<Arc<T>> {
        Ok(self
            .0
            .process()
            .handles()
            .get(HandleId::from_raw(res.rep()))?)
    }

    fn add_handle<T: Send + Sync + 'static>(
        &self,
        obj: Arc<T>,
    ) -> wasmtime::Result<Resource<Arc<T>>> {
        let id = self.0.process().handles().add(obj)?;
        Ok(Resource::new_own(id.raw()))
    }

    fn close_handle<T: 'static>(&self, res: Resource<T>) -> wasmtime::Result<()> {
        self.0
            .process()
            .handles()
            .close(HandleId::from_raw(res.rep()))?;
        Ok(())
    }
}

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:views-host;
            world host {
                import waos:views/display@0.1.0;
            }
        ",
        path: [
            "../waos-kernel/wit/waos-kernel",
            "wit/waos-views",
        ],
        imports: {
            default: trappable,
        },
        with: {
            "waos:kernel/handles.handle": waos_bridge_waos_kernel::HandleRep,
            "waos:views/display.window-config": waos_cap_views::WindowConfig,
            "waos:views/display.view-config": waos_cap_views::ViewConfig,
            "waos:views/display.view": super::ViewObject,
            "waos:views/display.window": super::WindowObject,
        },
    });
}

use bindings::waos::views::display;

pub struct ViewsBridge;

impl Interface for ViewsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        display::add_to_linker::<_, ViewsHost>(linker, |wp| ViewsView(wp))
    }
}

impl display::Host for ViewsView<'_> {
    fn screens(&mut self) -> wasmtime::Result<Result<Vec<display::ScreenInfo>, String>> {
        let Some(disp) = get_display(self.0.process()) else {
            return Ok(Err("display capability not granted".to_owned()));
        };
        Ok(disp
            .screens()
            .map(|list| list.into_iter().map(to_wit_screen).collect())
            .map_err(|e| e.to_string()))
    }

    fn screens_revision(&mut self) -> wasmtime::Result<Result<u64, String>> {
        let Some(disp) = get_display(self.0.process()) else {
            return Ok(Err("display capability not granted".to_owned()));
        };
        Ok(disp.screens_revision().map_err(|e| e.to_string()))
    }

    fn from_handle(
        &mut self,
        h: Resource<HandleRep>,
    ) -> wasmtime::Result<Result<Resource<ViewObject>, String>> {
        let handles = self.0.process().handles();
        let id = HandleId::from_raw(h.rep());
        let view = handles.get::<ViewHandle>(id);
        let _ = handles.close(id);
        match view {
            Ok(view) => Ok(Ok(self.add_handle(view)?)),
            Err(err) => Ok(Err(format!("handle is not a view: {err}"))),
        }
    }
}

impl<T: Send + 'static> display::HostWithStore<T> for ViewsHost {
    async fn request_view(
        accessor: &Accessor<T, Self>,
        config: Resource<ViewConfig>,
    ) -> wasmtime::Result<Result<Resource<ViewObject>, String>> {
        let (disp, cfg) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let (proc, table) = access.get().0.split_mut::<ViewsTable>();
            let cfg = table.0.delete(config)?;
            Ok((get_display(proc), cfg))
        })?;

        let Some(disp) = disp else {
            return Ok(Err("display capability not granted".to_owned()));
        };

        let view = match disp.request_view(cfg).await {
            Ok(v) => Arc::new(v),
            Err(e) => return Ok(Err(e.to_string())),
        };
        let res = accessor.with(|mut access| access.get().add_handle(view))?;
        Ok(Ok(res))
    }

    async fn wait_screens_change(
        accessor: &Accessor<T, Self>,
        seen: u64,
    ) -> wasmtime::Result<Result<u64, String>> {
        let disp = accessor.with(|mut access| get_display(access.get().0.process()));
        let Some(disp) = disp else {
            return Ok(Err("display capability not granted".to_owned()));
        };
        Ok(disp
            .wait_screens_change(seen)
            .await
            .map_err(|e| e.to_string()))
    }
}

impl display::HostWindowConfig for ViewsView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<WindowConfig>> {
        Ok(self
            .0
            .state_mut::<ViewsTable>()
            .0
            .push(WindowConfig::default())?)
    }

    fn set_title(&mut self, cfg: Resource<WindowConfig>, title: String) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.get_mut(&cfg)?.title = title;
        Ok(())
    }

    fn set_size(
        &mut self,
        cfg: Resource<WindowConfig>,
        size: display::Size,
    ) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.get_mut(&cfg)?.size = Some(from_wit_size(size));
        Ok(())
    }

    fn set_position(
        &mut self,
        cfg: Resource<WindowConfig>,
        position: display::Point,
    ) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.get_mut(&cfg)?.position = Some(from_wit_point(position));
        Ok(())
    }

    fn set_decorations(
        &mut self,
        cfg: Resource<WindowConfig>,
        decorations: bool,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<ViewsTable>()
            .0
            .get_mut(&cfg)?
            .decorations = decorations;
        Ok(())
    }

    fn set_resizable(
        &mut self,
        cfg: Resource<WindowConfig>,
        resizable: bool,
    ) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.get_mut(&cfg)?.resizable = resizable;
        Ok(())
    }

    fn set_visible(&mut self, cfg: Resource<WindowConfig>, visible: bool) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.get_mut(&cfg)?.visible = visible;
        Ok(())
    }

    fn drop(&mut self, cfg: Resource<WindowConfig>) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.delete(cfg)?;
        Ok(())
    }
}

impl display::HostViewConfig for ViewsView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<ViewConfig>> {
        Ok(self
            .0
            .state_mut::<ViewsTable>()
            .0
            .push(ViewConfig::default())?)
    }

    fn set_window(
        &mut self,
        cfg: Resource<ViewConfig>,
        window: Resource<WindowConfig>,
    ) -> wasmtime::Result<()> {
        let table = &mut self.0.state_mut::<ViewsTable>().0;
        let win_cfg = table.delete(window)?;
        table.get_mut(&cfg)?.window = Some(win_cfg);
        Ok(())
    }

    fn set_initial_data(
        &mut self,
        cfg: Resource<ViewConfig>,
        data: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<ViewsTable>()
            .0
            .get_mut(&cfg)?
            .initial_data = Some(data);
        Ok(())
    }

    fn drop(&mut self, cfg: Resource<ViewConfig>) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.delete(cfg)?;
        Ok(())
    }
}

impl display::HostView for ViewsView<'_> {
    fn id(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<u64> {
        Ok(self.get_handle(&view)?.id().raw())
    }

    fn metrics(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Result<display::ViewMetrics, String>> {
        let view = self.get_handle(&view)?;
        Ok(view
            .metrics()
            .map(to_wit_metrics)
            .map_err(|e| e.to_string()))
    }

    fn window(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Result<Option<Resource<WindowObject>>, String>> {
        let view = self.get_handle(&view)?;
        match view.window() {
            Ok(Some(win)) => Ok(Ok(Some(self.add_handle(Arc::new(win))?))),
            Ok(None) => Ok(Ok(None)),
            Err(e) => Ok(Err(e.to_string())),
        }
    }

    fn request_frame(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Result<(), String>> {
        let view = self.get_handle(&view)?;
        Ok(view.request_frame().map_err(|e| e.to_string()))
    }

    fn present(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<Result<(), String>> {
        let view = self.get_handle(&view)?;
        Ok(view.present().map_err(|e| e.to_string()))
    }

    fn set_cursor(
        &mut self,
        view: Resource<ViewObject>,
        cursor: String,
    ) -> wasmtime::Result<Result<(), String>> {
        let view = self.get_handle(&view)?;
        Ok(view.set_cursor(&cursor).map_err(|e| e.to_string()))
    }

    fn surface_handle(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Result<Option<Resource<HandleRep>>, String>> {
        let view = self.get_handle(&view)?;
        match view.surface_target() {
            Ok(Some(target)) => {
                let id = self.0.process().handles().add(target)?;
                Ok(Ok(Some(Resource::new_own(id.raw()))))
            }
            Ok(None) => Ok(Ok(None)),
            Err(e) => Ok(Err(e.to_string())),
        }
    }

    fn to_handle(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<Resource<HandleRep>> {
        let handles = self.0.process().handles();
        let obj = handles.clone_object(HandleId::from_raw(view.rep()))?;
        let dup = handles.add(obj)?;
        Ok(Resource::new_own(dup.raw()))
    }

    fn drop(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<()> {
        self.close_handle(view)
    }
}

impl<T: Send + 'static> display::HostViewWithStore<T> for ViewsHost {
    async fn next_event(
        accessor: &Accessor<T, Self>,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Result<Option<display::ViewEvent>, String>> {
        let view = accessor.with(|mut access| access.get().get_handle(&view))?;
        Ok(view
            .next_event()
            .await
            .map(|opt| opt.map(to_wit_event))
            .map_err(|e| e.to_string()))
    }
}

impl display::HostWindow for ViewsView<'_> {
    fn frame(
        &mut self,
        win: Resource<WindowObject>,
    ) -> wasmtime::Result<Result<display::Rect, String>> {
        let win = self.get_handle(&win)?;
        Ok(win.frame().map(to_wit_rect).map_err(|e| e.to_string()))
    }

    fn set_frame(
        &mut self,
        win: Resource<WindowObject>,
        frame: display::Rect,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win
            .set_frame(from_wit_rect(frame))
            .map_err(|e| e.to_string()))
    }

    fn set_title(
        &mut self,
        win: Resource<WindowObject>,
        title: String,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.set_title(&title).map_err(|e| e.to_string()))
    }

    fn set_min_size(
        &mut self,
        win: Resource<WindowObject>,
        size: Option<display::Size>,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win
            .set_min_size(size.map(from_wit_size))
            .map_err(|e| e.to_string()))
    }

    fn set_max_size(
        &mut self,
        win: Resource<WindowObject>,
        size: Option<display::Size>,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win
            .set_max_size(size.map(from_wit_size))
            .map_err(|e| e.to_string()))
    }

    fn show(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.show().map_err(|e| e.to_string()))
    }

    fn hide(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.hide().map_err(|e| e.to_string()))
    }

    fn close(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.close().map_err(|e| e.to_string()))
    }

    fn drag(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.drag().map_err(|e| e.to_string()))
    }

    fn is_maximized(
        &mut self,
        win: Resource<WindowObject>,
    ) -> wasmtime::Result<Result<bool, String>> {
        let win = self.get_handle(&win)?;
        Ok(win.is_maximized().map_err(|e| e.to_string()))
    }

    fn set_maximized(
        &mut self,
        win: Resource<WindowObject>,
        maximized: bool,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.set_maximized(maximized).map_err(|e| e.to_string()))
    }

    fn set_minimized(
        &mut self,
        win: Resource<WindowObject>,
        minimized: bool,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.set_minimized(minimized).map_err(|e| e.to_string()))
    }

    fn is_fullscreen(
        &mut self,
        win: Resource<WindowObject>,
    ) -> wasmtime::Result<Result<bool, String>> {
        let win = self.get_handle(&win)?;
        Ok(win.is_fullscreen().map_err(|e| e.to_string()))
    }

    fn set_fullscreen(
        &mut self,
        win: Resource<WindowObject>,
        fullscreen: bool,
        screen: Option<u64>,
    ) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win
            .set_fullscreen(fullscreen, screen.map(ScreenId::new))
            .map_err(|e| e.to_string()))
    }

    fn activate(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<Result<(), String>> {
        let win = self.get_handle(&win)?;
        Ok(win.activate().map_err(|e| e.to_string()))
    }

    fn drop(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        self.close_handle(win)
    }
}

fn get_display(proc: &ProcessHandle) -> Option<Arc<DisplayHandle>> {
    proc.namespace()
        .get::<DisplayHandle>(&Namespace::service_path(CAP_VIEWS_DISPLAY))
}

fn from_wit_point(p: display::Point) -> Point {
    Point { x: p.x, y: p.y }
}

fn to_wit_point(p: Point) -> display::Point {
    display::Point { x: p.x, y: p.y }
}

fn from_wit_size(s: display::Size) -> Size {
    Size {
        width: s.width,
        height: s.height,
    }
}

fn to_wit_size(s: Size) -> display::Size {
    display::Size {
        width: s.width,
        height: s.height,
    }
}

fn from_wit_rect(r: display::Rect) -> Rect {
    Rect {
        origin: from_wit_point(r.origin),
        size: from_wit_size(r.size),
    }
}

fn to_wit_rect(r: Rect) -> display::Rect {
    display::Rect {
        origin: to_wit_point(r.origin),
        size: to_wit_size(r.size),
    }
}

fn to_wit_metrics(m: ViewMetrics) -> display::ViewMetrics {
    display::ViewMetrics {
        width: m.width,
        height: m.height,
        scale: m.scale,
    }
}

fn to_wit_screen(s: ScreenInfo) -> display::ScreenInfo {
    display::ScreenInfo {
        id: s.id.raw(),
        name: s.name,
        physical_width: s.physical_width,
        physical_height: s.physical_height,
        scale: s.scale,
        refresh_rate_mhz: s.refresh_rate_mhz,
        frame: to_wit_rect(s.frame),
        visible_frame: to_wit_rect(s.visible_frame),
    }
}

fn to_wit_pointer(p: PointerEvent) -> display::PointerEvent {
    let phase = match p.phase {
        PointerPhase::Down => "down",
        PointerPhase::Move => "move",
        PointerPhase::Up => "up",
        PointerPhase::Cancel => "cancel",
        PointerPhase::Enter => "enter",
        PointerPhase::Leave => "leave",
        PointerPhase::Scroll => "scroll",
    };
    display::PointerEvent {
        phase: phase.to_owned(),
        pointer_id: p.pointer_id,
        x: p.x,
        y: p.y,
        buttons: p.buttons,
        scroll_dx: p.scroll_dx,
        scroll_dy: p.scroll_dy,
        timestamp_ns: p.timestamp_ns,
    }
}

fn to_wit_key(k: KeyEvent) -> display::KeyEvent {
    display::KeyEvent {
        pressed: k.pressed,
        repeat: k.repeat,
        code: k.code,
        key: k.key,
        text: k.text,
        modifiers: k.modifiers,
        timestamp_ns: k.timestamp_ns,
    }
}

fn to_wit_event(ev: ViewEvent) -> display::ViewEvent {
    match ev {
        ViewEvent::Frame { timestamp_ns } => display::ViewEvent::Frame(timestamp_ns),
        ViewEvent::Metrics(m) => display::ViewEvent::Metrics(to_wit_metrics(m)),
        ViewEvent::Pointer(p) => display::ViewEvent::Pointer(to_wit_pointer(p)),
        ViewEvent::Key(k) => display::ViewEvent::Key(to_wit_key(k)),
        ViewEvent::TextInput(text) => display::ViewEvent::TextInput(text),
        ViewEvent::Focus(focused) => display::ViewEvent::Focus(focused),
        ViewEvent::CloseRequested => display::ViewEvent::CloseRequested,
    }
}
