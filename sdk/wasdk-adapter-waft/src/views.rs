//! `waft_embedder::View` + `ViewHost` backed by `wasdk::views::View` and `Renderer`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use waft_embedder::{
    RequestId, Scene, ScreenId, Size, SystemBars, SystemMouseCursorKind, TextInputHost, View,
    ViewConstraints, ViewFocusDirection, ViewFocusState, ViewHost, ViewId, ViewMetrics,
    ViewPadding, WindowRef, slices,
};
use wasdk::views::{self, Insets, Metrics};

use crate::renderer::{DrawOutcome, Renderer};
use crate::text_input::WasdkTextInput;
use crate::windows::WasdkWindow;

pub(crate) struct WasdkView {
    id: ViewId,
    view: Arc<views::View>,
    surface: wgpu::Surface<'static>,
    renderer: Rc<Renderer>,
    metrics: Rc<Cell<ViewMetrics>>,
    text_input: Option<Rc<WasdkTextInput>>,
    clear: valo::Color,
    request_id: Option<RequestId>,
    initial_data: Option<String>,
    window: RefCell<Weak<WasdkWindow>>,
    frame_requested: Cell<bool>,
}

impl WasdkView {
    pub(crate) fn new(
        view: Arc<views::View>,
        renderer: Rc<Renderer>,
        clear: valo::Color,
        screen: Option<ScreenId>,
    ) -> Self {
        let id = ViewId(view.id());
        let surface = renderer.surface(&view);
        let metrics = Rc::new(Cell::new(convert_metrics(view.metrics(), screen)));
        let text_input = view
            .text_input()
            .map(|input| Rc::new(WasdkTextInput::new(input, Rc::clone(&metrics))));
        let req_id = view.request_id();
        let request_id = (req_id != 0).then_some(RequestId(req_id));
        let initial_data = view.initial_data();
        Self {
            id,
            view,
            surface,
            renderer,
            metrics,
            text_input,
            clear,
            request_id,
            initial_data,
            window: RefCell::new(Weak::new()),
            frame_requested: Cell::new(false),
        }
    }

    pub(crate) fn platform_view(&self) -> &Arc<views::View> {
        &self.view
    }

    pub(crate) fn wasdk_text_input(&self) -> Option<Rc<WasdkTextInput>> {
        self.text_input.clone()
    }

    pub(crate) fn set_window(&self, window: &Rc<WasdkWindow>) {
        *self.window.borrow_mut() = Rc::downgrade(window);
    }

    pub(crate) fn set_metrics(&self, metrics: Metrics, screen: Option<ScreenId>) {
        self.metrics.set(convert_metrics(metrics, screen));
    }

    pub(crate) fn scale(&self) -> f64 {
        self.metrics.get().device_pixel_ratio
    }

    pub(crate) fn request_frame(&self) {
        self.frame_requested.set(true);
        self.view.request_frame();
    }

    pub(crate) fn take_frame_requested(&self) -> bool {
        self.frame_requested.replace(false)
    }
}

impl View for WasdkView {
    fn id(&self) -> ViewId {
        self.id
    }

    fn metrics(&self) -> ViewMetrics {
        self.metrics.get()
    }

    fn present(&self, scene: Arc<Scene>, size: Size) {
        let width = size.width().round().max(1.0) as u32;
        let height = size.height().round().max(1.0) as u32;
        let picture = slices(&scene, |_| None).picture_with_room();
        match self
            .renderer
            .draw(&picture, &self.surface, [width, height], self.clear)
        {
            DrawOutcome::Ready(frame) => {
                // `queue.present(frame)` already invokes `wasdk-wgpu`'s `view.present()`.
                self.renderer.present(frame);
            }
            DrawOutcome::Retry => {
                self.request_frame();
            }
            DrawOutcome::Skip => {}
        }
    }

    fn host(&self) -> &dyn ViewHost {
        self
    }

    fn initial_data(&self) -> Option<String> {
        self.initial_data.clone()
    }

    fn request_id(&self) -> Option<RequestId> {
        self.request_id
    }

    fn window(&self) -> Option<WindowRef> {
        self.window.borrow().upgrade().map(|w| w as WindowRef)
    }
}

impl ViewHost for WasdkView {
    fn text_input(&self) -> Option<&dyn TextInputHost> {
        self.text_input.as_deref().map(|t| t as &dyn TextInputHost)
    }

    fn activate_system_cursor(&self, _device: i64, kind: SystemMouseCursorKind) {
        self.view.set_cursor(cursor_name_of(kind));
    }

    fn request_focus_change(&self, _state: ViewFocusState, _direction: ViewFocusDirection) {}

    fn set_framework_handles_back(&self, handles: bool) {
        self.view.set_handles_back(handles);
    }

    fn system_bars(&self) -> Option<&dyn SystemBars> {
        None
    }
}

fn convert_metrics(m: Metrics, screen: Option<ScreenId>) -> ViewMetrics {
    let width = f64::from(m.width.max(1));
    let height = f64::from(m.height.max(1));
    let dpr = if m.scale > 0.0 { m.scale } else { 1.0 };
    ViewMetrics {
        physical_size: [width, height],
        physical_constraints: ViewConstraints::tight(width, height),
        device_pixel_ratio: dpr,
        padding: convert_insets(m.padding),
        view_insets: convert_insets(m.view_insets),
        view_padding: convert_insets(m.padding),
        system_gesture_insets: ViewPadding::ZERO,
        title_bar_area: None,
        screen,
    }
}

fn convert_insets(insets: Insets) -> ViewPadding {
    ViewPadding {
        top: insets.top,
        right: insets.right,
        bottom: insets.bottom,
        left: insets.left,
    }
}

fn cursor_name_of(kind: SystemMouseCursorKind) -> &'static str {
    match kind {
        SystemMouseCursorKind::None => "none",
        SystemMouseCursorKind::Basic => "default",
        SystemMouseCursorKind::Click => "pointer",
        SystemMouseCursorKind::Forbidden => "not-allowed",
        SystemMouseCursorKind::Wait => "wait",
        SystemMouseCursorKind::Progress => "progress",
        SystemMouseCursorKind::ContextMenu => "context-menu",
        SystemMouseCursorKind::Help => "help",
        SystemMouseCursorKind::Text => "text",
        SystemMouseCursorKind::VerticalText => "vertical-text",
        SystemMouseCursorKind::Cell => "cell",
        SystemMouseCursorKind::Precise => "crosshair",
        SystemMouseCursorKind::Move => "move",
        SystemMouseCursorKind::Grab => "grab",
        SystemMouseCursorKind::Grabbing => "grabbing",
        SystemMouseCursorKind::NoDrop => "no-drop",
        SystemMouseCursorKind::Alias => "alias",
        SystemMouseCursorKind::Copy => "copy",
        SystemMouseCursorKind::Disappearing => "default",
        SystemMouseCursorKind::AllScroll => "all-scroll",
        SystemMouseCursorKind::ResizeLeftRight => "ew-resize",
        SystemMouseCursorKind::ResizeUpDown => "ns-resize",
        SystemMouseCursorKind::ResizeUpLeftDownRight => "nwse-resize",
        SystemMouseCursorKind::ResizeUpRightDownLeft => "nesw-resize",
        SystemMouseCursorKind::ResizeUp => "n-resize",
        SystemMouseCursorKind::ResizeDown => "s-resize",
        SystemMouseCursorKind::ResizeLeft => "w-resize",
        SystemMouseCursorKind::ResizeRight => "e-resize",
        SystemMouseCursorKind::ResizeUpLeft => "nw-resize",
        SystemMouseCursorKind::ResizeUpRight => "ne-resize",
        SystemMouseCursorKind::ResizeDownLeft => "sw-resize",
        SystemMouseCursorKind::ResizeDownRight => "se-resize",
        SystemMouseCursorKind::ResizeColumn => "col-resize",
        SystemMouseCursorKind::ResizeRow => "row-resize",
        SystemMouseCursorKind::ZoomIn => "zoom-in",
        SystemMouseCursorKind::ZoomOut => "zoom-out",
    }
}
