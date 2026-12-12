//! `waft_embedder::Platform` and `AppExit` backed by WaOS4 `wasdk`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::mpsc::UnboundedSender;
use waft_embedder::valo_images::open_image_codec;
use waft_embedder::{
    AppExit, AppLifecycleState, Brightness, Clipboard, Dispatcher, FileDialogs, FontSource,
    ImageCodecFuture, Locale, Opener, Picture, Platform, RequestId, Screens, TargetPlatform,
    ViewError, ViewId, ViewRef, WindowBackground, WindowConfig, default_font_families,
};
use wasdk::{lifecycle, system, views};
use web_time::Instant;

use crate::clipboard::WasdkClipboard;
use crate::dispatcher::Wake;
use crate::event_loop::Event;
use crate::file_dialogs::WasdkFileDialogs;
use crate::fonts::ProgramFonts;
use crate::opener::WasdkOpener;
use crate::renderer::Renderer;
use crate::screens::WasdkScreens;
use crate::system::{brightness_of, instant_of, locale_of, target_platform_of};
use crate::views::WasdkView;
use crate::windows::{WasdkWindow, build_window_config, clear_color_of, view_error_of};

struct ViewEntry {
    view: Rc<WasdkView>,
    _window: Option<Rc<WasdkWindow>>,
}

pub(crate) struct WasdkPlatform {
    target_platform: TargetPlatform,
    brightness: Cell<Brightness>,
    locales: RefCell<Vec<Locale>>,
    screens: WasdkScreens,
    clipboard: WasdkClipboard,
    opener: WasdkOpener,
    file_dialogs: WasdkFileDialogs,
    views: Rc<RefCell<BTreeMap<ViewId, ViewEntry>>>,
    requested_backgrounds: RefCell<HashMap<RequestId, WindowBackground>>,
    renderer: Rc<Renderer>,
    wake: Arc<Wake>,
    tx: UnboundedSender<Event>,
}

impl WasdkPlatform {
    pub(crate) fn new(renderer: Rc<Renderer>, tx: UnboundedSender<Event>) -> Rc<Self> {
        let views: Rc<RefCell<BTreeMap<ViewId, ViewEntry>>> = Rc::default();
        let views_lookup = Rc::clone(&views);
        let file_dialogs = WasdkFileDialogs::new(Rc::new(move |id| {
            views_lookup
                .borrow()
                .get(&id)
                .map(|entry| Rc::clone(&entry.view))
        }));
        Rc::new(Self {
            target_platform: target_platform_of(system::os()),
            brightness: Cell::new(brightness_of(system::platform_brightness())),
            locales: RefCell::new(system::locales().into_iter().map(locale_of).collect()),
            screens: WasdkScreens::new(),
            clipboard: WasdkClipboard,
            opener: WasdkOpener,
            file_dialogs,
            views,
            requested_backgrounds: RefCell::default(),
            renderer,
            wake: Arc::new(Wake::new(tx.clone())),
            tx,
        })
    }

    pub(crate) fn wake(&self) -> &Arc<Wake> {
        &self.wake
    }

    pub(crate) fn add_view(&self, view: Arc<views::View>) -> Rc<WasdkView> {
        let req_id = RequestId(view.request_id());
        let bg = self
            .requested_backgrounds
            .borrow_mut()
            .remove(&req_id)
            .unwrap_or(WindowBackground::Solid);
        let clear = clear_color_of(bg);
        let win = view.window();
        let view = Rc::new(WasdkView::new(
            view,
            Rc::clone(&self.renderer),
            clear,
            self.screens.primary_id(),
        ));
        let window = win.map(|w| {
            let host_window = Rc::new(WasdkWindow::new(w, Rc::clone(&view)));
            view.set_window(&host_window);
            host_window
        });
        let id = ViewId(view.platform_view().id());
        self.views.borrow_mut().insert(
            id,
            ViewEntry {
                view: Rc::clone(&view),
                _window: window,
            },
        );
        view
    }

    pub(crate) fn remove_view(&self, id: ViewId) -> bool {
        self.views.borrow_mut().remove(&id).is_some()
    }

    pub(crate) fn get_view(&self, id: ViewId) -> Option<Rc<WasdkView>> {
        self.views
            .borrow()
            .get(&id)
            .map(|entry| Rc::clone(&entry.view))
    }

    pub(crate) fn has_views(&self) -> bool {
        !self.views.borrow().is_empty()
    }

    pub(crate) fn drop_request(&self, request: RequestId) {
        self.requested_backgrounds.borrow_mut().remove(&request);
    }

    pub(crate) fn refresh_screens(&self) {
        self.screens.refresh();
    }

    pub(crate) fn primary_screen_id(&self) -> Option<waft_embedder::ScreenId> {
        self.screens.primary_id()
    }

    /// Re-reads host brightness & locales; returns `(brightness_changed, locales_changed)`.
    pub(crate) fn refresh_system(&self) -> (bool, bool) {
        let new_brightness = brightness_of(system::platform_brightness());
        let brightness_changed = self.brightness.replace(new_brightness) != new_brightness;

        let new_locales: Vec<Locale> = system::locales().into_iter().map(locale_of).collect();
        let locales_changed = {
            let mut cur = self.locales.borrow_mut();
            if *cur != new_locales {
                *cur = new_locales;
                true
            } else {
                false
            }
        };
        (brightness_changed, locales_changed)
    }

    pub(crate) async fn flush_clipboard(&self) {
        wasdk::clipboard::flush().await;
    }
}

impl Platform for WasdkPlatform {
    fn target_platform(&self) -> TargetPlatform {
        self.target_platform
    }

    fn request_frame(&self, view: ViewId) {
        if let Some(v) = self.get_view(view) {
            v.request_frame();
        }
    }

    fn now(&self) -> Instant {
        instant_of(wasdk::monotonic_clock::now())
    }

    fn dispatcher(&self) -> Arc<dyn Dispatcher> {
        Arc::clone(&self.wake) as Arc<dyn Dispatcher>
    }

    fn views(&self) -> Vec<ViewRef> {
        self.views
            .borrow()
            .values()
            .map(|entry| Rc::clone(&entry.view) as ViewRef)
            .collect()
    }

    fn view(&self, id: ViewId) -> Option<ViewRef> {
        self.get_view(id).map(|v| v as ViewRef)
    }

    fn request_view(
        &self,
        config: WindowConfig,
        initial_data: Option<String>,
    ) -> Result<RequestId, ViewError> {
        let wit_cfg = build_window_config(&config);
        let id = views::request_view(&wit_cfg, initial_data.as_deref()).map_err(view_error_of)?;
        let req = RequestId(id);
        self.requested_backgrounds
            .borrow_mut()
            .insert(req, config.background);
        Ok(req)
    }

    fn locales(&self) -> Vec<Locale> {
        self.locales.borrow().clone()
    }

    fn platform_brightness(&self) -> Brightness {
        self.brightness.get()
    }

    /// Reads the current lifecycle state from the host (`wasdk:lifecycle`) on startup so
    /// `WidgetsApp` initializes `SchedulerBinding::lifecycle_state` accurately and forwards
    /// `NavigationNotification::can_handle_pop` to `ViewHost::set_framework_handles_back`.
    fn initial_lifecycle_state(&self) -> Option<AppLifecycleState> {
        Some(app_lifecycle_state_of(lifecycle::state()))
    }

    fn font_source(&self) -> Option<Box<dyn FontSource>> {
        Some(Box::new(ProgramFonts::new()))
    }

    fn default_font_families(&self) -> Vec<String> {
        default_font_families(self.target_platform)
    }

    fn open_image_codec(&self, bytes: Arc<[u8]>) -> ImageCodecFuture {
        open_image_codec(Some(self.renderer.image_loader()), bytes)
    }

    fn import_pixels(&self, pixels: valo::PixelBuffer) -> Option<waft_embedder::Image> {
        self.renderer.import_pixels(pixels)
    }

    fn picture_to_image_sync(
        &self,
        picture: &Picture,
        width: u32,
        height: u32,
    ) -> Option<waft_embedder::Image> {
        self.renderer.picture_to_image_sync(picture, width, height)
    }

    fn screens(&self) -> Option<&dyn Screens> {
        Some(&self.screens)
    }

    fn clipboard(&self) -> Option<&dyn Clipboard> {
        Some(&self.clipboard)
    }

    fn file_dialogs(&self) -> Option<&dyn FileDialogs> {
        Some(&self.file_dialogs)
    }

    fn app_exit(&self) -> Option<&dyn AppExit> {
        Some(self)
    }

    fn opener(&self) -> Option<&dyn Opener> {
        Some(&self.opener)
    }
}

impl AppExit for WasdkPlatform {
    fn quit(&self, _exit_code: i32) {
        let _ = self.tx.unbounded_send(Event::Quit);
    }
}

pub(crate) fn app_lifecycle_state_of(state: lifecycle::LifecycleState) -> AppLifecycleState {
    match state {
        lifecycle::LifecycleState::Resumed => AppLifecycleState::Resumed,
        lifecycle::LifecycleState::Inactive => AppLifecycleState::Inactive,
        lifecycle::LifecycleState::Hidden => AppLifecycleState::Hidden,
        lifecycle::LifecycleState::Paused => AppLifecycleState::Paused,
    }
}
