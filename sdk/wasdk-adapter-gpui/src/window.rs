//! `gpui::PlatformWindow` backed by `wasdk::views::View` + `gpui_wgpu::WgpuRenderer`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gpui::{
    AnyWindowHandle, Bounds, Capslock, DevicePixels, DispatchEventResult, Edges, GpuSpecs,
    KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, ModifiersChangedEvent, Pixels, PlatformAtlas,
    PlatformDisplay, PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton,
    PromptLevel, RequestFrameOptions, Scene, Size, TextInputConfiguration, TextInputStateChange,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowInsets,
    WindowParams, WindowVisibility, px, size,
};
use gpui_wgpu::{WgpuAtlas, WgpuContext, WgpuRenderer, WgpuSurfaceConfig};
use raw_window_handle::{HandleError, HasDisplayHandle, HasWindowHandle};
use wasdk::views::{Insets, KeyKind, Metrics, PointerPhase, View, ViewEvent};
use wasdk::windows::Window as SystemWindow;

use crate::display::bounds_of;
use crate::input::PointerState;
use crate::keys::{HeldModifiers, KeyMeaning};
use crate::slot::Slot;
use crate::text_input::{AppliedEdit, ENTER, TextInputBridge, Typing, snapshot_input_handler};

pub(crate) struct WasdkWindow {
    shared: Rc<WindowShared>,
}

pub(crate) struct WindowShared {
    handle: AnyWindowHandle,
    context: WgpuContext,
    atlas: Arc<WgpuAtlas>,
    display: Rc<dyn PlatformDisplay>,
    appearance: Rc<Cell<WindowAppearance>>,
    view: RefCell<Option<AttachedView>>,
    state: RefCell<WindowState>,
    callbacks: Callbacks,
    force_render: Cell<bool>,
}

struct AttachedView {
    view: Arc<View>,
    system_window: Option<SystemWindow>,
    renderer: RefCell<WgpuRenderer>,
    text_input: Option<RefCell<TextInputBridge>>,
}

struct WindowState {
    bounds: Bounds<Pixels>,
    scale: f32,
    insets: WindowInsets,
    title: String,
    active: bool,
    hovered: bool,
    pointer: PointerState,
    keys: HeldModifiers,
    input_handler: Option<PlatformInputHandler>,
    text_input_configuration: TextInputConfiguration,
}

type ResizeCallback = Box<dyn FnMut(Size<Pixels>, f32)>;
type InputCallback = Box<dyn FnMut(PlatformInput) -> DispatchEventResult>;

#[derive(Default)]
struct Callbacks {
    request_frame: Slot<Box<dyn FnMut(RequestFrameOptions)>>,
    input: Slot<InputCallback>,
    active_status_change: Slot<Box<dyn FnMut(bool)>>,
    hover_status_change: Slot<Box<dyn FnMut(bool)>>,
    resize: Slot<ResizeCallback>,
    insets_changed: Slot<Box<dyn FnMut(WindowInsets)>>,
    moved: Slot<Box<dyn FnMut()>>,
    should_close: Slot<Box<dyn FnMut() -> bool>>,
    close: Slot<Box<dyn FnOnce()>>,
    appearance_changed: Slot<Box<dyn FnMut()>>,
}

impl WasdkWindow {
    pub(crate) fn open(
        handle: AnyWindowHandle,
        params: &WindowParams,
        context: WgpuContext,
        display: Rc<dyn PlatformDisplay>,
        scale: f32,
        appearance: Rc<Cell<WindowAppearance>>,
    ) -> Self {
        let title = params
            .titlebar
            .as_ref()
            .and_then(|t| t.title.as_ref())
            .map(ToString::to_string)
            .unwrap_or_default();
        #[allow(clippy::arc_with_non_send_sync)]
        let atlas = Arc::new(WgpuAtlas::from_context(&context));
        let shared = Rc::new(WindowShared {
            handle,
            context,
            atlas,
            display,
            appearance,
            view: RefCell::new(None),
            state: RefCell::new(WindowState {
                bounds: params.bounds,
                scale,
                insets: WindowInsets::default(),
                title,
                active: true,
                hovered: false,
                pointer: PointerState::default(),
                keys: HeldModifiers::default(),
                input_handler: None,
                text_input_configuration: TextInputConfiguration::default(),
            }),
            callbacks: Callbacks::default(),
            force_render: Cell::new(true),
        });
        Self { shared }
    }

    pub(crate) fn shared(&self) -> Rc<WindowShared> {
        Rc::clone(&self.shared)
    }
}

impl WindowShared {
    pub(crate) fn handle(&self) -> AnyWindowHandle {
        self.handle
    }

    pub(crate) fn view(&self) -> Option<Arc<View>> {
        self.view.borrow().as_ref().map(|a| Arc::clone(&a.view))
    }

    pub(crate) fn attach(&self, view: Arc<View>) -> anyhow::Result<()> {
        let system_window = view.window();
        let metrics = view.metrics();
        let surface = self
            .context
            .instance
            .create_surface(view.clone())
            .map_err(|error| anyhow::anyhow!("no surface on the view: {error}"))?;
        let renderer = WgpuRenderer::new_from_surface_with_atlas(
            &self.context,
            surface,
            WgpuSurfaceConfig {
                size: size(
                    DevicePixels(metrics.width.max(1) as i32),
                    DevicePixels(metrics.height.max(1) as i32),
                ),
                transparent: false,
                preferred_present_mode: None,
            },
            Arc::clone(&self.atlas),
        )?;

        if let Some(window) = &system_window {
            let title = self.state.borrow().title.clone();
            if !title.is_empty() {
                window.set_title(&title);
            }
            self.state.borrow_mut().bounds.origin = bounds_of(window.frame()).origin;
        }

        let text_input = view
            .text_input()
            .map(|ti| RefCell::new(TextInputBridge::new(ti)));

        *self.view.borrow_mut() = Some(AttachedView {
            view,
            system_window,
            renderer: RefCell::new(renderer),
            text_input,
        });
        self.resized(&metrics);
        self.request_frame();
        Ok(())
    }

    pub(crate) fn view_event(&self, event: ViewEvent) {
        match event {
            ViewEvent::Frame(_) => self.frame_arrived(),
            ViewEvent::Metrics(metrics) => self.resized(&metrics),
            ViewEvent::Pointer(pointer) => {
                let (input, hover_changed) = {
                    let mut st = self.state.borrow_mut();
                    let mods = st.keys.modifiers();
                    let out = st.pointer.pointer(&pointer, mods);
                    let next_hovered =
                        !matches!(pointer.phase, PointerPhase::Leave | PointerPhase::Cancel);
                    let hover_changed = if st.hovered != next_hovered {
                        st.hovered = next_hovered;
                        Some(next_hovered)
                    } else {
                        None
                    };
                    (out, hover_changed)
                };
                if let Some(hovered) = hover_changed {
                    let _ = self.callbacks.hover_status_change.call(|cb| cb(hovered));
                }
                if let Some(input) = input {
                    let _ = self.callbacks.input.call(|cb| cb(input));
                }
            }
            ViewEvent::Scroll(scroll) => {
                let input = {
                    let mut st = self.state.borrow_mut();
                    let mods = st.keys.modifiers();
                    st.pointer.scroll(&scroll, mods)
                };
                let _ = self.callbacks.input.call(|cb| cb(input));
            }
            ViewEvent::Pinch(pinch) => {
                let input = {
                    let mut st = self.state.borrow_mut();
                    let mods = st.keys.modifiers();
                    st.pointer.pinch(&pinch, mods)
                };
                let _ = self.callbacks.input.call(|cb| cb(input));
            }
            ViewEvent::Rotate(_) => {}
            ViewEvent::ScrollInertiaCancel => {
                let input = {
                    let st = self.state.borrow();
                    st.pointer.scroll_inertia_cancel(st.keys.modifiers())
                };
                let _ = self.callbacks.input.call(|cb| cb(input));
            }
            ViewEvent::Key(wasdk::views::KeyInput { event: key, reply }) => {
                let meaning = self.state.borrow_mut().keys.meaning(&key);
                let mut handled = false;
                match meaning {
                    KeyMeaning::ModifiersChanged(modifiers, capslock) => {
                        let _ = self.callbacks.input.call(|cb| {
                            cb(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                                modifiers,
                                capslock,
                            }))
                        });
                        handled = true;
                    }
                    KeyMeaning::Keystroke { keystroke, kind } => match kind {
                        KeyKind::Down | KeyKind::Repeat => {
                            let key_char = keystroke.key_char.clone();
                            let result = self.callbacks.input.call(|cb| {
                                cb(PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke,
                                    is_held: kind == KeyKind::Repeat,
                                    prefer_character_input: false,
                                }))
                            });
                            let consumed = result.is_some_and(|r| !r.propagate);
                            if consumed {
                                handled = true;
                            } else if let Some(text) = key_char {
                                let mut inserted = false;
                                self.with_input_handler(|handler| {
                                    handler.replace_text_in_range(None, &text);
                                    inserted = true;
                                });
                                handled = inserted;
                            }
                        }
                        KeyKind::Up => {
                            let result = self
                                .callbacks
                                .input
                                .call(|cb| cb(PlatformInput::KeyUp(KeyUpEvent { keystroke })));
                            handled = result.is_some_and(|r| !r.propagate);
                        }
                    },
                    KeyMeaning::Unnamed => {}
                }
                reply.handled(handled);
            }
            ViewEvent::Focus(focused) => {
                let cleared = {
                    let mut st = self.state.borrow_mut();
                    st.active = focused;
                    if !focused {
                        st.pointer.reset_clicks();
                    }
                    if !focused && st.keys.clear() {
                        Some((st.keys.modifiers(), st.keys.capslock()))
                    } else {
                        None
                    }
                };
                if let Some((modifiers, capslock)) = cleared {
                    let _ = self.callbacks.input.call(|cb| {
                        cb(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                            modifiers,
                            capslock,
                        }))
                    });
                }
                let _ = self.callbacks.active_status_change.call(|cb| cb(focused));
            }
            ViewEvent::TextInputEditingValue(value) => {
                let marked = self
                    .with_input_handler(|handler| handler.marked_text_range())
                    .flatten();
                let Some(edit) = self.with_text_input_bridge(|bridge| bridge.apply(value, marked))
                else {
                    return;
                };
                match edit {
                    AppliedEdit::Calls(calls) => {
                        self.with_input_handler(|handler| {
                            for call in calls {
                                call.perform(handler);
                            }
                        });
                    }
                    AppliedEdit::Typing(typing) => {
                        for step in typing {
                            self.type_step(step);
                        }
                    }
                }
            }
            ViewEvent::TextInputAction(_) => self.type_step(Typing::Key(ENTER)),
            ViewEvent::TextInputClosed => {
                self.with_text_input_bridge(|bridge| bridge.closed());
                self.with_input_handler(|handler| handler.unmark_text());
            }
            ViewEvent::CloseRequested => {
                let should_close = self.callbacks.should_close.call(|cb| cb()).unwrap_or(true);
                if should_close {
                    self.close_system_window();
                }
            }
            ViewEvent::PopRoute => {}
            ViewEvent::WindowChanged => {
                let moved = {
                    let view_guard = self.view.borrow();
                    if let Some(window) = view_guard.as_ref().and_then(|a| a.system_window.as_ref())
                    {
                        let origin = bounds_of(window.frame()).origin;
                        let mut st = self.state.borrow_mut();
                        if st.bounds.origin != origin {
                            st.bounds.origin = origin;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if moved {
                    let _ = self.callbacks.moved.call(|cb| cb());
                }
            }
        }
    }

    pub(crate) fn view_closed(&self) {
        *self.view.borrow_mut() = None;
        let _ = self.callbacks.close.take_and_call(|cb| cb());
    }

    pub(crate) fn appearance_changed(&self) {
        let _ = self.callbacks.appearance_changed.call(|cb| cb());
    }

    /// Temporarily takes the `PlatformInputHandler` out of `RefCell<WindowState>` so re-entrant
    /// GPUI calls inside `replace_text_in_range` never double-borrow `WindowState`.
    fn with_input_handler<R>(&self, f: impl FnOnce(&mut PlatformInputHandler) -> R) -> Option<R> {
        let mut handler = self.state.borrow_mut().input_handler.take()?;
        let out = f(&mut handler);
        let mut st = self.state.borrow_mut();
        if st.input_handler.is_none() {
            st.input_handler = Some(handler);
        }
        Some(out)
    }

    fn with_text_input_bridge<R>(&self, f: impl FnOnce(&mut TextInputBridge) -> R) -> Option<R> {
        let view = self.view.borrow();
        let bridge = view.as_ref().and_then(|a| a.text_input.as_ref())?;
        Some(f(&mut bridge.borrow_mut()))
    }

    fn sync_text_input(&self) {
        let snapshot = self
            .with_input_handler(|handler| snapshot_input_handler(Some(handler)))
            .unwrap_or_else(|| snapshot_input_handler(None));
        let (scale, configuration) = {
            let st = self.state.borrow();
            (st.scale, st.text_input_configuration.clone())
        };
        self.with_text_input_bridge(|bridge| bridge.sync(snapshot, &configuration, scale));
    }

    fn type_step(&self, step: Typing) {
        match step {
            Typing::Text(text) => {
                self.with_input_handler(|handler| handler.replace_text_in_range(None, &text));
            }
            Typing::Preview(text) => {
                self.with_input_handler(|handler| {
                    handler.replace_and_mark_text_in_range(None, &text, None)
                });
            }
            Typing::EndPreview => {
                self.with_input_handler(|handler| handler.unmark_text());
            }
            Typing::Key(key) => {
                let keystroke = Keystroke {
                    modifiers: Modifiers::default(),
                    key: key.to_owned(),
                    key_char: None,
                };
                let _ = self.callbacks.input.call(|cb| {
                    cb(PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: keystroke.clone(),
                        is_held: false,
                        prefer_character_input: false,
                    }))
                });
                let _ = self
                    .callbacks
                    .input
                    .call(|cb| cb(PlatformInput::KeyUp(KeyUpEvent { keystroke })));
            }
        }
    }

    pub(crate) fn set_cursor(&self, cursor: &str) {
        if let Some(attached) = self.view.borrow().as_ref() {
            attached.view.set_cursor(cursor);
        }
    }

    pub(crate) fn request_frame(&self) {
        if let Some(view) = self.view() {
            view.request_frame();
        }
    }

    fn frame_arrived(&self) {
        let force_render = self.force_render.replace(false);
        let _ = self.callbacks.request_frame.call(|cb| {
            cb(RequestFrameOptions {
                force_render,
                ..Default::default()
            })
        });
        self.sync_text_input();
    }

    fn resized(&self, metrics: &Metrics) {
        let scale = (metrics.scale as f32).max(1.0);
        let logical = size(
            px(metrics.width as f32 / scale),
            px(metrics.height as f32 / scale),
        );
        let next_insets = insets_of(metrics, scale);
        let insets_changed = {
            let mut st = self.state.borrow_mut();
            st.bounds.size = logical;
            st.scale = scale;
            if st.insets != next_insets {
                st.insets = next_insets.clone();
                true
            } else {
                false
            }
        };
        if let Some(attached) = self.view.borrow().as_ref()
            && metrics.width > 0
            && metrics.height > 0
        {
            attached.renderer.borrow_mut().update_drawable_size(size(
                DevicePixels(metrics.width as i32),
                DevicePixels(metrics.height as i32),
            ));
        }
        self.force_render.set(true);
        let _ = self.callbacks.resize.call(|cb| cb(logical, scale));
        if insets_changed {
            let _ = self.callbacks.insets_changed.call(|cb| cb(next_insets));
        }
    }

    fn close_system_window(&self) {
        if let Some(attached) = self.view.borrow().as_ref()
            && let Some(win) = &attached.system_window
        {
            win.close();
        }
    }
}

impl Drop for WasdkWindow {
    fn drop(&mut self) {
        self.shared.close_system_window();
    }
}

impl HasWindowHandle for WasdkWindow {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasDisplayHandle for WasdkWindow {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl PlatformWindow for WasdkWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.shared.state.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        self.shared
            .view
            .borrow()
            .as_ref()
            .and_then(|a| a.system_window.as_ref())
            .is_some_and(|w| w.is_maximized())
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        self.shared.state.borrow().bounds.size
    }

    fn resize(&mut self, new_size: Size<Pixels>) {
        self.shared.state.borrow_mut().bounds.size = new_size;
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            let mut frame = window.frame();
            frame.size.width = f64::from(f32::from(new_size.width));
            frame.size.height = f64::from(f32::from(new_size.height));
            window.set_frame(frame);
        }
    }

    fn scale_factor(&self) -> f32 {
        self.shared.state.borrow().scale
    }

    fn appearance(&self) -> WindowAppearance {
        self.shared.appearance.get()
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::clone(&self.shared.display))
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.shared.state.borrow().pointer.position()
    }

    fn modifiers(&self) -> Modifiers {
        self.shared.state.borrow().keys.modifiers()
    }

    fn capslock(&self) -> Capslock {
        self.shared.state.borrow().keys.capslock()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.shared.state.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.shared.state.borrow_mut().input_handler.take()
    }

    fn set_text_input_configuration(&mut self, configuration: TextInputConfiguration) {
        self.shared.state.borrow_mut().text_input_configuration = configuration;
    }

    fn show_soft_keyboard(&self) {
        self.shared
            .with_text_input_bridge(|bridge| bridge.show_keyboard());
        // Defer reconciliation to the end of the next frame so calling `request_virtual_keyboard`
        // from inside a GPUI event handler never queries `PlatformInputHandler` re-entrantly.
        self.shared.request_frame();
    }

    fn hide_soft_keyboard(&self) {
        self.shared
            .with_text_input_bridge(|bridge| bridge.hide_keyboard());
    }

    fn text_input_state_changed(&self, change: TextInputStateChange) {
        let needs_sync = self
            .shared
            .with_text_input_bridge(|bridge| bridge.state_changed(change))
            .unwrap_or(false);
        if needs_sync {
            self.shared.request_frame();
        }
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            window.show();
            window.activate();
        }
    }

    fn is_active(&self) -> bool {
        self.shared.state.borrow().active
    }

    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }

    fn is_hovered(&self) -> bool {
        self.shared.state.borrow().hovered
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn set_title(&mut self, title: &str) {
        self.shared.state.borrow_mut().title = title.to_owned();
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            window.set_title(title);
        }
    }

    fn get_title(&self) -> String {
        self.shared.state.borrow().title.clone()
    }

    fn set_background_appearance(&self, _background_appearance: WindowBackgroundAppearance) {}

    fn minimize(&self) {
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            window.set_minimized(true);
        }
    }

    fn zoom(&self) {
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            window.set_maximized(!window.is_maximized());
        }
    }

    fn toggle_fullscreen(&self) {
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            window.set_fullscreen(!window.is_fullscreen(), None);
        }
    }

    fn is_fullscreen(&self) -> bool {
        self.shared
            .view
            .borrow()
            .as_ref()
            .and_then(|a| a.system_window.as_ref())
            .is_some_and(|w| w.is_fullscreen())
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        let shared: Weak<WindowShared> = Rc::downgrade(&self.shared);
        Some(Rc::new(move || {
            if let Some(shared) = shared.upgrade() {
                shared.request_frame();
            }
        }))
    }

    fn schedule_frame(&self) {
        self.shared.request_frame();
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.shared.callbacks.request_frame.set(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.shared.callbacks.input.set(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.shared.callbacks.active_status_change.set(callback);
    }

    fn on_visibility_change(&self, _callback: Box<dyn FnMut(WindowVisibility)>) {}

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.shared.callbacks.hover_status_change.set(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.shared.callbacks.resize.set(callback);
    }

    fn insets(&self) -> WindowInsets {
        self.shared.state.borrow().insets.clone()
    }

    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        self.shared.callbacks.insets_changed.set(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.moved.set(callback);
    }

    fn on_display_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.shared.callbacks.should_close.set(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.shared.callbacks.close.set(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.appearance_changed.set(callback);
    }

    fn draw(&self, scene: &Scene) {
        let drawn = {
            let view = self.shared.view.borrow();
            match view.as_ref() {
                Some(attached) => attached.renderer.borrow_mut().draw(scene),
                None => return,
            }
        };
        if !drawn {
            // GPUI clears `dirty` before calling `draw()`. Preserve `force_render` and ask the
            // host for another frame opportunity so a transient `Timeout` / `Outdated` surface
            // failure cannot leave a stale frame on screen. (When the view is occluded, the host's
            // visibility gate parks the request until visible again, preventing spin.)
            self.shared.force_render.set(true);
            self.shared.request_frame();
        }
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        Arc::clone(&self.shared.atlas) as Arc<dyn PlatformAtlas>
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.shared
            .view
            .borrow()
            .as_ref()
            .and_then(|attached| attached.renderer.borrow().gpu_specs())
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        let scale = self.shared.state.borrow().scale;
        let view = self.shared.view.borrow();
        if let Some(bridge) = view.as_ref().and_then(|a| a.text_input.as_ref()) {
            bridge.borrow_mut().update_caret_bounds(bounds, scale);
        }
    }

    fn start_window_move(&self) {
        if let Some(attached) = self.shared.view.borrow().as_ref()
            && let Some(window) = &attached.system_window
        {
            window.drag();
        }
    }
}

fn insets_of(metrics: &Metrics, scale: f32) -> WindowInsets {
    WindowInsets {
        safe_area: edges_of(&metrics.padding, scale),
        ime: edges_of(&metrics.view_insets, scale),
        ..WindowInsets::default()
    }
}

fn edges_of(insets: &Insets, scale: f32) -> Edges<Pixels> {
    let logical = |physical: f64| px(physical as f32 / scale);
    Edges {
        top: logical(insets.top),
        right: logical(insets.right),
        bottom: logical(insets.bottom),
        left: logical(insets.left),
    }
}
