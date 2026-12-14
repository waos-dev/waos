//! WIT bridge for `wasdk:views/{windows,screens,views}@0.2.0` and `waos:views/handles@0.1.0`.

mod convert;

use std::sync::Arc;

use waos_bridge_waos_kernel::HandleRep;
use waos_cap_views::{
    CAP_VIEWS_DISPLAY, DisplayHandle, KeyReply, ScreenId, ScreenInfo, TextInputHandle,
    ViewChangeHandle, ViewConfig, ViewHandle, WindowConfig, WindowHandle,
};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess, stream_reader};
use wasmtime::component::{Access, HasData, Linker, Resource, ResourceTable, StreamReader};

use crate::convert::{
    default_wit_metrics, default_wit_rect, from_wit_editing_value, from_wit_pixel_rect,
    from_wit_point, from_wit_rect, from_wit_size, from_wit_text_input_config, to_wit_error,
    to_wit_event, to_wit_metrics, to_wit_rect,
};

/// Binds a `DisplayHandle` capability at `/svc/views.display`.
pub fn with_display(env: ProcessEnv, display: Arc<DisplayHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_VIEWS_DISPLAY), display)
}

#[derive(Default)]
struct ViewsTable(ResourceTable);

pub type ViewObject = Arc<ViewHandle>;
pub type WindowObject = Arc<WindowHandle>;
pub type TextInputObject = Arc<TextInputHandle>;
pub type KeyReplyObject = Arc<KeyReply>;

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
                import wasdk:views/windows@0.2.0;
                import wasdk:views/screens@0.2.0;
                import wasdk:views/views@0.2.0;
                import waos:views/handles@0.1.0;
            }
        ",
        path: [
            "../waos-kernel/wit/waos-kernel",
            "wit/wasdk-views",
            "wit/waos-views-handles",
        ],
        imports: {
            "wasdk:views/screens.watch-screens": store | trappable,
            "wasdk:views/views.watch-views": store | trappable,
            "wasdk:views/views.[method]view.events": store | trappable,
            default: trappable,
        },
        with: {
            "waos:kernel/handles.handle": waos_bridge_waos_kernel::HandleRep,
            "wasdk:views/windows.window-config": waos_cap_views::WindowConfig,
            "wasdk:views/windows.window": super::WindowObject,
            "wasdk:views/screens.screen": waos_cap_views::ScreenInfo,
            "wasdk:views/views.view": super::ViewObject,
            "wasdk:views/views.text-input": super::TextInputObject,
            "wasdk:views/views.key-reply": super::KeyReplyObject,
        },
    });
}

use bindings::waos::views::handles as wit_handles;
use bindings::wasdk::views::{screens, views, windows};

pub struct ViewsBridge;

impl Interface for ViewsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        windows::add_to_linker::<_, ViewsHost>(linker, |wp| ViewsView(wp))?;
        screens::add_to_linker::<_, ViewsHost>(linker, |wp| ViewsView(wp))?;
        views::add_to_linker::<_, ViewsHost>(linker, |wp| ViewsView(wp))?;
        wit_handles::add_to_linker::<_, ViewsHost>(linker, |wp| ViewsView(wp))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// wasdk:views/windows
// ---------------------------------------------------------------------------

impl windows::Host for ViewsView<'_> {}

impl windows::HostWindowConfig for ViewsView<'_> {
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
        size: windows::Size,
    ) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.get_mut(&cfg)?.size = Some(from_wit_size(size));
        Ok(())
    }

    fn set_position(
        &mut self,
        cfg: Resource<WindowConfig>,
        position: windows::Point,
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

impl windows::HostWindow for ViewsView<'_> {
    fn frame(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<windows::Rect> {
        let win = self.get_handle(&win)?;
        Ok(win
            .frame()
            .map(to_wit_rect)
            .unwrap_or_else(|_| default_wit_rect()))
    }

    fn set_frame(
        &mut self,
        win: Resource<WindowObject>,
        frame: windows::Rect,
    ) -> wasmtime::Result<()> {
        let win = self.get_handle(&win)?;
        let _ = win.set_frame(from_wit_rect(frame));
        Ok(())
    }

    fn set_title(&mut self, win: Resource<WindowObject>, title: String) -> wasmtime::Result<()> {
        let win = self.get_handle(&win)?;
        let _ = win.set_title(&title);
        Ok(())
    }

    fn set_min_size(
        &mut self,
        win: Resource<WindowObject>,
        size: Option<windows::Size>,
    ) -> wasmtime::Result<()> {
        let win = self.get_handle(&win)?;
        let _ = win.set_min_size(size.map(from_wit_size));
        Ok(())
    }

    fn set_max_size(
        &mut self,
        win: Resource<WindowObject>,
        size: Option<windows::Size>,
    ) -> wasmtime::Result<()> {
        let win = self.get_handle(&win)?;
        let _ = win.set_max_size(size.map(from_wit_size));
        Ok(())
    }

    fn show(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.show();
        Ok(())
    }

    fn hide(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.hide();
        Ok(())
    }

    fn close(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.close();
        Ok(())
    }

    fn drag(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.drag();
        Ok(())
    }

    fn is_maximized(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<bool> {
        Ok(self.get_handle(&win)?.is_maximized().unwrap_or(false))
    }

    fn set_maximized(
        &mut self,
        win: Resource<WindowObject>,
        maximized: bool,
    ) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.set_maximized(maximized);
        Ok(())
    }

    fn set_minimized(
        &mut self,
        win: Resource<WindowObject>,
        minimized: bool,
    ) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.set_minimized(minimized);
        Ok(())
    }

    fn is_fullscreen(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<bool> {
        Ok(self.get_handle(&win)?.is_fullscreen().unwrap_or(false))
    }

    fn set_fullscreen(
        &mut self,
        win: Resource<WindowObject>,
        fullscreen: bool,
        screen: Option<u64>,
    ) -> wasmtime::Result<()> {
        let _ = self
            .get_handle(&win)?
            .set_fullscreen(fullscreen, screen.map(ScreenId::new));
        Ok(())
    }

    fn activate(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&win)?.activate();
        Ok(())
    }

    fn drop(&mut self, win: Resource<WindowObject>) -> wasmtime::Result<()> {
        self.close_handle(win)
    }
}

// ---------------------------------------------------------------------------
// wasdk:views/screens
// ---------------------------------------------------------------------------

impl screens::Host for ViewsView<'_> {
    fn screens(&mut self) -> wasmtime::Result<Vec<Resource<ScreenInfo>>> {
        let Some(disp) = get_display(self.0.process()) else {
            return Ok(Vec::new());
        };
        let list = disp.screens().unwrap_or_default();
        let table = &mut self.0.state_mut::<ViewsTable>().0;
        let mut out = Vec::with_capacity(list.len());
        for info in list {
            out.push(table.push(info)?);
        }
        Ok(out)
    }
}

impl screens::HostWithStore<WasmProcess> for ViewsHost {
    fn watch_screens(mut access: Access<WasmProcess, Self>) -> wasmtime::Result<StreamReader<()>> {
        let stream = get_display(access.get().0.process())
            .and_then(|disp| disp.subscribe_screen_changes().ok());
        stream_reader(access, stream, |_, ()| Ok(()))
    }
}

impl screens::HostScreen for ViewsView<'_> {
    fn id(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<u64> {
        Ok(self.0.state_mut::<ViewsTable>().0.get(&screen)?.id.raw())
    }

    fn name(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<String> {
        Ok(self
            .0
            .state_mut::<ViewsTable>()
            .0
            .get(&screen)?
            .name
            .clone())
    }

    fn size(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<screens::PixelSize> {
        let info = self.0.state_mut::<ViewsTable>().0.get(&screen)?;
        Ok(screens::PixelSize {
            width: info.physical_width,
            height: info.physical_height,
        })
    }

    fn scale(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<f64> {
        Ok(self.0.state_mut::<ViewsTable>().0.get(&screen)?.scale)
    }

    fn refresh_rate(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<u32> {
        Ok(self
            .0
            .state_mut::<ViewsTable>()
            .0
            .get(&screen)?
            .refresh_rate_mhz)
    }

    fn frame(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<windows::Rect> {
        Ok(to_wit_rect(
            self.0.state_mut::<ViewsTable>().0.get(&screen)?.frame,
        ))
    }

    fn visible_frame(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<windows::Rect> {
        Ok(to_wit_rect(
            self.0
                .state_mut::<ViewsTable>()
                .0
                .get(&screen)?
                .visible_frame,
        ))
    }

    fn drop(&mut self, screen: Resource<ScreenInfo>) -> wasmtime::Result<()> {
        self.0.state_mut::<ViewsTable>().0.delete(screen)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// wasdk:views/views
// ---------------------------------------------------------------------------

impl views::Host for ViewsView<'_> {
    fn views(&mut self) -> wasmtime::Result<Vec<Resource<ViewObject>>> {
        let Some(disp) = get_display(self.0.process()) else {
            return Ok(Vec::new());
        };
        let list = disp.views().unwrap_or_default();
        let mut out = Vec::with_capacity(list.len());
        for view in list {
            out.push(self.add_handle(Arc::new(view))?);
        }
        Ok(out)
    }

    fn request_view(
        &mut self,
        config: Resource<WindowConfig>,
        initial_data: Option<String>,
    ) -> wasmtime::Result<Result<views::RequestId, views::ViewError>> {
        let win_cfg = self.0.state_mut::<ViewsTable>().0.get(&config)?.clone();
        let Some(disp) = get_display(self.0.process()) else {
            return Ok(Err(views::ViewError::Failed(
                "display capability not granted".to_owned(),
            )));
        };
        let req = ViewConfig {
            window: Some(win_cfg),
            initial_data,
        };
        Ok(disp
            .request_view(req)
            .map(|id| id.raw())
            .map_err(to_wit_error))
    }
}

impl views::HostWithStore<WasmProcess> for ViewsHost {
    fn watch_views(
        mut access: Access<WasmProcess, Self>,
    ) -> wasmtime::Result<StreamReader<views::ViewChange>> {
        let stream = get_display(access.get().0.process())
            .and_then(|disp| disp.subscribe_view_changes().ok());
        stream_reader(access, stream, |store, change| match change {
            ViewChangeHandle::Added(view) => {
                let id = store.data().process().handles().add(Arc::new(view))?;
                Ok(views::ViewChange::Added(Resource::new_own(id.raw())))
            }
            ViewChangeHandle::Removed(id) => Ok(views::ViewChange::Removed(id.raw())),
            ViewChangeHandle::RequestFailed { request_id, error } => {
                Ok(views::ViewChange::RequestFailed(views::RequestFailure {
                    request: request_id.raw(),
                    error: to_wit_error(error),
                }))
            }
        })
    }
}

impl views::HostView for ViewsView<'_> {
    fn id(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<u64> {
        Ok(self.get_handle(&view)?.id().raw())
    }

    fn request_id(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<u64> {
        Ok(self.get_handle(&view)?.request_id().raw())
    }

    fn initial_data(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<Option<String>> {
        Ok(self.get_handle(&view)?.initial_data())
    }

    fn metrics(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<views::Metrics> {
        let view = self.get_handle(&view)?;
        Ok(view
            .metrics()
            .map(to_wit_metrics)
            .unwrap_or_else(|_| default_wit_metrics()))
    }

    fn window(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Option<Resource<WindowObject>>> {
        let view = self.get_handle(&view)?;
        match view.window().ok().flatten() {
            Some(win) => Ok(Some(self.add_handle(Arc::new(win))?)),
            None => Ok(None),
        }
    }

    fn request_frame(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&view)?.request_frame();
        Ok(())
    }

    fn present(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&view)?.present();
        Ok(())
    }

    fn set_cursor(&mut self, view: Resource<ViewObject>, cursor: String) -> wasmtime::Result<()> {
        let _ = self.get_handle(&view)?.set_cursor(&cursor);
        Ok(())
    }

    fn set_handles_back(
        &mut self,
        view: Resource<ViewObject>,
        handles: bool,
    ) -> wasmtime::Result<()> {
        let _ = self.get_handle(&view)?.set_handles_back(handles);
        Ok(())
    }

    fn text_input(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Option<Resource<TextInputObject>>> {
        let view = self.get_handle(&view)?;
        match view.text_input().ok().flatten() {
            Some(ti) => Ok(Some(self.add_handle(Arc::new(ti))?)),
            None => Ok(None),
        }
    }

    fn drop(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<()> {
        self.close_handle(view)
    }
}

impl views::HostKeyReply for ViewsView<'_> {
    fn handled(&mut self, reply: Resource<KeyReplyObject>, handled: bool) -> wasmtime::Result<()> {
        self.get_handle(&reply)?.answer(handled);
        Ok(())
    }

    fn drop(&mut self, reply: Resource<KeyReplyObject>) -> wasmtime::Result<()> {
        self.close_handle(reply)
    }
}

impl views::HostTextInput for ViewsView<'_> {
    fn set_client(
        &mut self,
        ti: Resource<TextInputObject>,
        configuration: views::TextInputConfiguration,
    ) -> wasmtime::Result<()> {
        let _ = self
            .get_handle(&ti)?
            .set_client(from_wit_text_input_config(configuration));
        Ok(())
    }

    fn update_config(
        &mut self,
        ti: Resource<TextInputObject>,
        configuration: views::TextInputConfiguration,
    ) -> wasmtime::Result<()> {
        let _ = self
            .get_handle(&ti)?
            .update_config(from_wit_text_input_config(configuration));
        Ok(())
    }

    fn set_editing_state(
        &mut self,
        ti: Resource<TextInputObject>,
        value: views::TextEditingValue,
    ) -> wasmtime::Result<()> {
        let _ = self
            .get_handle(&ti)?
            .set_editing_state(from_wit_editing_value(value));
        Ok(())
    }

    fn set_caret_rect(
        &mut self,
        ti: Resource<TextInputObject>,
        rect: views::PixelRect,
    ) -> wasmtime::Result<()> {
        let _ = self
            .get_handle(&ti)?
            .set_caret_rect(from_wit_pixel_rect(rect));
        Ok(())
    }

    fn set_composing_rect(
        &mut self,
        ti: Resource<TextInputObject>,
        rect: views::PixelRect,
    ) -> wasmtime::Result<()> {
        let _ = self
            .get_handle(&ti)?
            .set_composing_rect(from_wit_pixel_rect(rect));
        Ok(())
    }

    fn show(&mut self, ti: Resource<TextInputObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&ti)?.show();
        Ok(())
    }

    fn hide(&mut self, ti: Resource<TextInputObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&ti)?.hide();
        Ok(())
    }

    fn clear_client(&mut self, ti: Resource<TextInputObject>) -> wasmtime::Result<()> {
        let _ = self.get_handle(&ti)?.clear_client();
        Ok(())
    }

    fn drop(&mut self, ti: Resource<TextInputObject>) -> wasmtime::Result<()> {
        self.close_handle(ti)
    }
}

impl views::HostViewWithStore<WasmProcess> for ViewsHost {
    fn events(
        mut access: Access<WasmProcess, Self>,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Option<StreamReader<views::ViewEvent>>> {
        let view = access.get().get_handle(&view)?;
        let Some(stream) = view.take_events().ok().flatten() else {
            return Ok(None);
        };
        Ok(Some(stream_reader(access, Some(stream), |store, ev| {
            to_wit_event(ev, |reply| {
                let id = store.data().process().handles().add(Arc::new(reply))?;
                Ok(Resource::new_own(id.raw()))
            })
        })?))
    }
}

// ---------------------------------------------------------------------------
// waos:views/handles
// ---------------------------------------------------------------------------

impl wit_handles::Host for ViewsView<'_> {
    fn surface_handle(
        &mut self,
        view: Resource<ViewObject>,
    ) -> wasmtime::Result<Option<Resource<HandleRep>>> {
        let view = self.get_handle(&view)?;
        match view.surface_target().ok().flatten() {
            Some(target) => {
                let id = self.0.process().handles().add(target)?;
                Ok(Some(Resource::new_own(id.raw())))
            }
            None => Ok(None),
        }
    }

    fn to_handle(&mut self, view: Resource<ViewObject>) -> wasmtime::Result<Resource<HandleRep>> {
        let handles = self.0.process().handles();
        let obj = handles.clone_object(HandleId::from_raw(view.rep()))?;
        let dup = handles.add(obj)?;
        Ok(Resource::new_own(dup.raw()))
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

fn get_display(proc: &ProcessHandle) -> Option<Arc<DisplayHandle>> {
    proc.namespace()
        .get::<DisplayHandle>(&Namespace::service_path(CAP_VIEWS_DISPLAY))
}
