//! `waft_embedder::HostWindow` + `WindowSizeLimits` over `wasdk::windows`.

use std::rc::Rc;
use std::time::Duration;

use waft_embedder::{
    HostWindow, IconImage, RawWindowHandle, Rect, ScreenId, Size, ViewError, ViewRef,
    WindowBackground, WindowConfig, WindowSizeLimits,
};
use wasdk::{views, windows};

use crate::views::WasdkView;

pub(crate) struct WasdkWindow {
    window: windows::Window,
    view: Rc<WasdkView>,
}

impl WasdkWindow {
    pub(crate) fn new(window: windows::Window, view: Rc<WasdkView>) -> Self {
        Self { window, view }
    }
}

impl HostWindow for WasdkWindow {
    fn view(&self) -> ViewRef {
        Rc::clone(&self.view) as ViewRef
    }

    fn frame(&self) -> Rect {
        let f = self.window.frame();
        Rect::from_ltwh(f.origin.x, f.origin.y, f.size.width, f.size.height)
    }

    fn set_frame(&self, frame: Rect, _animate: Option<Duration>) {
        self.window.set_frame(windows::Rect {
            origin: windows::Point {
                x: frame.left,
                y: frame.top,
            },
            size: windows::Size {
                width: frame.width(),
                height: frame.height(),
            },
        });
    }

    fn set_title(&self, title: &str) {
        self.window.set_title(title);
    }

    fn set_icon(&self, _icon: Option<&IconImage>) {}

    fn show(&self) {
        self.window.show();
    }

    fn hide(&self) {
        self.window.hide();
    }

    fn activate(&self) {
        self.window.activate();
    }

    fn is_minimized(&self) -> bool {
        false
    }

    fn is_occluded(&self) -> bool {
        false
    }

    fn close(&self) {
        self.window.close();
    }

    fn size_limits(&self) -> Option<&dyn WindowSizeLimits> {
        Some(self)
    }

    fn drag(&self) {
        self.window.drag();
    }

    fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }

    fn set_maximized(&self, maximized: bool) {
        self.window.set_maximized(maximized);
    }

    fn set_minimized(&self, minimized: bool) {
        self.window.set_minimized(minimized);
    }

    fn is_fullscreen(&self) -> bool {
        self.window.is_fullscreen()
    }

    fn set_fullscreen(&self, fullscreen: bool, screen: Option<ScreenId>) {
        self.window.set_fullscreen(fullscreen, screen.map(|s| s.0));
    }

    fn native_handle(&self) -> Option<RawWindowHandle> {
        None
    }
}

impl WindowSizeLimits for WasdkWindow {
    fn set_min_size(&self, size: Option<Size>) {
        self.window.set_min_size(size.map(|s| windows::Size {
            width: s.width(),
            height: s.height(),
        }));
    }

    fn set_max_size(&self, size: Option<Size>) {
        self.window.set_max_size(size.map(|s| windows::Size {
            width: s.width(),
            height: s.height(),
        }));
    }
}

pub(crate) fn build_window_config(config: &WindowConfig) -> windows::WindowConfig {
    let out = windows::WindowConfig::new();
    if !config.title.is_empty() {
        out.set_title(&config.title);
    }
    if config.size[0] > 0.0 && config.size[1] > 0.0 {
        out.set_size(windows::Size {
            width: config.size[0],
            height: config.size[1],
        });
    }
    if let Some([x, y]) = config.position {
        out.set_position(windows::Point { x, y });
    }
    out.set_decorations(config.decorations);
    out.set_resizable(config.resizable);
    out.set_visible(config.visible);
    out
}

pub(crate) fn clear_color_of(background: WindowBackground) -> valo::Color {
    if background.sees_through() {
        valo::Color::TRANSPARENT
    } else {
        valo::Color::WHITE
    }
}

pub(crate) fn view_error_of(err: views::ViewError) -> ViewError {
    match err {
        views::ViewError::Unsupported => ViewError::Unsupported,
        views::ViewError::Revoked => ViewError::Failed("views capability revoked".to_owned()),
        views::ViewError::Failed(msg) => ViewError::Failed(msg),
    }
}
