//! `gpui::Platform` implementation over WaOS4 `wasdk`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use futures::channel::{mpsc, oneshot};
use gpui::{
    Action, ActivityGuard, AnyWindowHandle, BackgroundExecutor, ClipboardEntry, ClipboardItem,
    ClipboardString, CursorStyle, DummyKeyboardMapper, ForegroundExecutor, Image, ImageFormat,
    Keymap, Menu, MenuItem, OperatingSystem, OwnedMenu, PathPromptOptions, Platform,
    PlatformDisplay, PlatformInfo, PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTarget,
    PlatformTextSystem, PlatformWindow, Task, ThermalState, WindowAppearance, WindowKind,
    WindowParams,
};
use gpui_wgpu::WgpuContext;
use wasdk::clipboard::{self, CopyOptions};
use wasdk::data_transfer::DataDraft;
use wasdk::file_picker::{self, FolderOptions, OpenOptions, SaveOptions};
use wasdk::opener;
use wasdk::screens;
use wasdk::system::{self, Brightness, OperatingSystem as WasdkOs};
use wasdk::views;
use wasdk::windows::{Size as ViewSize, WindowConfig};

use crate::dispatcher::WasdkDispatcher;
use crate::display::WasdkDisplay;
use crate::event_loop::Notice;
use crate::input::cursor_name;
use crate::slot::Slot;
use crate::text_system::WasdkTextSystem;
use crate::window::{WasdkWindow, WindowShared};

const CLIPBOARD_METADATA_MIME: &str = "application/x-gpui-clipboard-metadata";

pub(crate) struct WasdkPlatform {
    pub(crate) dispatcher: Arc<WasdkDispatcher>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    context: WgpuContext,
    notices: mpsc::UnboundedSender<Notice>,
    appearance: Rc<Cell<WindowAppearance>>,
    pub(crate) pending_windows: RefCell<HashMap<u64, Rc<WindowShared>>>,
    pub(crate) windows: RefCell<HashMap<u64, Rc<WindowShared>>>,
    active_window: Cell<Option<AnyWindowHandle>>,
    cursor: Cell<&'static str>,
    cursor_hidden: Cell<bool>,
    menus: RefCell<Vec<OwnedMenu>>,
    callbacks: PlatformCallbacks,
}

#[derive(Default)]
struct PlatformCallbacks {
    quit: Slot<Box<dyn FnMut() -> bool>>,
    displays_changed: Slot<Box<dyn FnMut()>>,
}

impl WasdkPlatform {
    pub(crate) fn new(context: WgpuContext, notices: mpsc::UnboundedSender<Notice>) -> Self {
        let dispatcher = Arc::new(WasdkDispatcher::new(notices.clone()));
        Self {
            background_executor: BackgroundExecutor::new(dispatcher.clone()),
            foreground_executor: ForegroundExecutor::new(dispatcher.clone()),
            dispatcher,
            text_system: Arc::new(WasdkTextSystem::new()),
            context,
            notices,
            appearance: Rc::new(Cell::new(appearance_of(system::platform_brightness()))),
            pending_windows: RefCell::new(HashMap::new()),
            windows: RefCell::new(HashMap::new()),
            active_window: Cell::new(None),
            cursor: Cell::new("default"),
            cursor_hidden: Cell::new(false),
            menus: RefCell::new(Vec::new()),
            callbacks: PlatformCallbacks::default(),
        }
    }

    pub(crate) fn should_quit(&self) -> bool {
        self.callbacks.quit.call(|cb| cb()).unwrap_or(true)
    }

    pub(crate) fn displays_changed(&self) {
        let _ = self.callbacks.displays_changed.call(|cb| cb());
    }

    pub(crate) fn system_changed(&self) {
        let next = appearance_of(system::platform_brightness());
        if self.appearance.replace(next) != next {
            let windows: Vec<_> = self.windows.borrow().values().cloned().collect();
            for window in windows {
                window.appearance_changed();
            }
        }
    }

    pub(crate) fn set_active_window(&self, handle: Option<AnyWindowHandle>) {
        self.active_window.set(handle);
    }

    fn active_view(&self) -> Option<Arc<views::View>> {
        let windows = self.windows.borrow();
        if let Some(active) = self.active_window.get()
            && let Some(found) = windows
                .values()
                .find(|w| w.handle() == active)
                .and_then(|w| w.view())
        {
            return Some(found);
        }
        windows.values().find_map(|w| w.view())
    }

    fn primary_display_rc(&self) -> Rc<dyn PlatformDisplay> {
        self.displays()
            .into_iter()
            .next()
            .unwrap_or_else(|| Rc::new(WasdkDisplay::assumed()))
    }

    pub(crate) fn mouse_moved(&self) {
        if self.cursor_hidden.replace(false) {
            self.apply_cursor(self.cursor.get());
        }
    }

    fn apply_cursor(&self, cursor: &str) {
        for window in self.windows.borrow().values() {
            window.set_cursor(cursor);
        }
    }
}

impl Platform for WasdkPlatform {
    fn platform_info(&self) -> PlatformInfo {
        let os = match system::os() {
            WasdkOs::Macos => OperatingSystem::Mac,
            WasdkOs::Windows => OperatingSystem::Windows,
            WasdkOs::Linux | WasdkOs::Android => OperatingSystem::Linux,
            WasdkOs::Ios | WasdkOs::Fuchsia | WasdkOs::Other => OperatingSystem::Mac,
        };
        PlatformInfo {
            os,
            target: PlatformTarget::Native,
        }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        Arc::clone(&self.text_system)
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        on_finish_launching();
    }

    fn quit(&self) {
        let _ = self.notices.unbounded_send(Notice::Quit);
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {}

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        let list = screens::screens();
        if list.is_empty() {
            vec![Rc::new(WasdkDisplay::assumed())]
        } else {
            list.iter()
                .map(|s| Rc::new(WasdkDisplay::from_screen(s)) as Rc<dyn PlatformDisplay>)
                .collect()
        }
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.primary_display_rc())
    }

    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.displays_changed.set(callback);
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.active_window.get()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        params: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        if let WindowKind::AnchoredPopup(_) = params.kind {
            return Err(gpui::popup::PopupNotSupportedError.into());
        }

        let win_cfg = build_window_config(&params);
        let request_id = views::request_view(&win_cfg, None)
            .map_err(|err| anyhow!("request_view failed: {err:?}"))?;

        let display = self.primary_display_rc();
        let scale = screens::screens()
            .first()
            .map(|s| s.scale() as f32)
            .unwrap_or(2.0);
        let window = WasdkWindow::open(
            handle,
            &params,
            self.context.clone(),
            display,
            scale,
            Rc::clone(&self.appearance),
        );
        self.pending_windows
            .borrow_mut()
            .insert(request_id, window.shared());
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        self.appearance.get()
    }

    fn open_url(&self, url: &str) {
        let url = url.to_owned();
        self.foreground_executor
            .spawn(async move {
                if let Err(err) = opener::open_link(url).await {
                    log::warn!("opener::open_link failed: {err:?}");
                }
            })
            .detach();
    }

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("WaOS registers no URL schemes")))
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        let parent = self.active_view();
        self.foreground_executor
            .spawn(async move {
                let parent_ref = parent.as_deref().map(views::View::raw);
                let result = if options.directories {
                    let opts = FolderOptions::new();
                    if let Some(label) = options.prompt.as_ref() {
                        opts.set_confirm_label(label.as_ref());
                    }
                    opts.set_writable(true);
                    file_picker::open_folder(parent_ref, &opts)
                        .await
                        .map(|opt| opt.map(|e| vec![PathBuf::from(e.path())]))
                        .map_err(|err| anyhow!("open_folder failed: {err:?}"))
                } else {
                    let opts = OpenOptions::new();
                    if let Some(label) = options.prompt.as_ref() {
                        opts.set_confirm_label(label.as_ref());
                    }
                    opts.set_writable(true);
                    if options.multiple {
                        file_picker::open_files(parent_ref, &opts)
                            .await
                            .map(|entries| {
                                if entries.is_empty() {
                                    None
                                } else {
                                    Some(
                                        entries
                                            .into_iter()
                                            .map(|e| PathBuf::from(e.path()))
                                            .collect(),
                                    )
                                }
                            })
                            .map_err(|err| anyhow!("open_files failed: {err:?}"))
                    } else {
                        file_picker::open_file(parent_ref, &opts)
                            .await
                            .map(|opt| opt.map(|e| vec![PathBuf::from(e.path())]))
                            .map_err(|err| anyhow!("open_file failed: {err:?}"))
                    }
                };
                let _ = tx.send(result);
            })
            .detach();
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        let parent = self.active_view();
        let suggested = suggested_name.map(str::to_owned);
        self.foreground_executor
            .spawn(async move {
                let parent_ref = parent.as_deref().map(views::View::raw);
                let opts = SaveOptions::new();
                if let Some(name) = suggested.as_deref() {
                    opts.set_suggested_name(name);
                }
                let result = file_picker::save_file(parent_ref, &opts)
                    .await
                    .map(|opt| opt.map(|e| PathBuf::from(e.path())))
                    .map_err(|err| anyhow!("save_file failed: {err:?}"));
                let _ = tx.send(result);
            })
            .detach();
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, path: &Path) {
        let path = path.to_string_lossy().into_owned();
        self.foreground_executor
            .spawn(async move {
                if let Err(err) = opener::reveal_file(path).await {
                    log::warn!("opener::reveal_file failed: {err:?}");
                }
            })
            .detach();
    }

    fn open_with_system(&self, path: &Path) {
        let path = path.to_string_lossy().into_owned();
        self.foreground_executor
            .spawn(async move {
                if let Err(err) = opener::open_file(path).await {
                    log::warn!("opener::open_file failed: {err:?}");
                }
            })
            .detach();
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.callbacks.quit.set(callback);
    }

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}

    fn on_system_sleep(&self, _callback: Box<dyn FnMut()>) {}

    fn on_system_wake(&self, _callback: Box<dyn FnMut()>) {}

    fn set_menus(&self, menus: Vec<Menu>, _keymap: &Keymap) {
        *self.menus.borrow_mut() = menus.into_iter().map(|menu| menu.owned()).collect();
    }

    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        Some(self.menus.borrow().clone())
    }

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::noop()))
    }

    fn compositor_name(&self) -> &'static str {
        "WaOS"
    }

    fn app_path(&self) -> Result<PathBuf> {
        Err(anyhow!("a WaOS program has no path of its own"))
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Err(anyhow!("a WaOS program has no auxiliary executables"))
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        let name = cursor_name(style);
        if self.cursor.replace(name) != name && !self.cursor_hidden.get() {
            self.apply_cursor(name);
        }
    }

    fn hide_cursor_until_mouse_moves(&self) {
        if !self.cursor_hidden.replace(true) {
            self.apply_cursor("none");
        }
    }

    fn is_cursor_visible(&self) -> bool {
        !self.cursor_hidden.get()
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        wasdk::block_on(async {
            let mut entries = Vec::new();
            for item in clipboard::items().await {
                let types = item.types();
                if let Some(text_mime) = types
                    .iter()
                    .find(|t| *t == "text/plain" || t.starts_with("text/plain;"))
                    && let Ok(stream) = item.read(text_mime.clone()).await
                {
                    let bytes = stream.collect().await;
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let metadata = if types.iter().any(|t| t == CLIPBOARD_METADATA_MIME)
                        && let Ok(meta_stream) = item.read(CLIPBOARD_METADATA_MIME.to_owned()).await
                    {
                        let meta_bytes = meta_stream.collect().await;
                        String::from_utf8(meta_bytes).ok()
                    } else {
                        None
                    };
                    entries.push(ClipboardEntry::String(ClipboardString { text, metadata }));
                    continue;
                }
                if let Some((image_mime, format)) = types.iter().find_map(|t| {
                    let base = t.split(';').next().unwrap_or(t).trim();
                    ImageFormat::from_mime_type(base).map(|fmt| (t.clone(), fmt))
                }) && let Ok(stream) = item.read(image_mime).await
                {
                    let bytes = stream.collect().await;
                    entries.push(ClipboardEntry::Image(Image::from_bytes(format, bytes)));
                }
            }
            (!entries.is_empty()).then_some(ClipboardItem { entries })
        })
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        let entries: Vec<ClipboardEntry> = item.into_entries().collect();
        if entries.is_empty() {
            return;
        }
        self.foreground_executor
            .spawn(async move {
                let mut drafts = Vec::with_capacity(entries.len());
                for entry in entries {
                    let draft = DataDraft::new();
                    match entry {
                        ClipboardEntry::String(s) => {
                            draft.add_data("text/plain", s.text.as_bytes());
                            if let Some(meta) = s.metadata {
                                draft.add_data(CLIPBOARD_METADATA_MIME, meta.as_bytes());
                            }
                            drafts.push(draft);
                        }
                        ClipboardEntry::Image(image) => {
                            draft.add_data(image.format.mime_type(), &image.bytes);
                            drafts.push(draft);
                        }
                        ClipboardEntry::ExternalPaths(paths) => {
                            for path in paths.paths() {
                                let file_draft = DataDraft::new();
                                file_draft.add_file(&path.to_string_lossy());
                                drafts.push(file_draft);
                            }
                        }
                    }
                }
                if drafts.is_empty() {
                    return;
                }
                let options = CopyOptions::new();
                if let Err(err) = clipboard::write(drafts, &options).await {
                    log::warn!("clipboard write failed: {err:?}");
                }
            })
            .detach();
    }

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("WaOS keeps no credentials")))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(UnknownLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}
}

fn appearance_of(brightness: Brightness) -> WindowAppearance {
    match brightness {
        Brightness::Light => WindowAppearance::Light,
        Brightness::Dark => WindowAppearance::Dark,
    }
}

fn build_window_config(params: &WindowParams) -> WindowConfig {
    let cfg = WindowConfig::new();
    if let Some(title) = params.titlebar.as_ref().and_then(|t| t.title.as_ref()) {
        cfg.set_title(title.as_ref());
    }
    cfg.set_size(ViewSize {
        width: f64::from(f32::from(params.bounds.size.width)).max(1.0),
        height: f64::from(f32::from(params.bounds.size.height)).max(1.0),
    });
    cfg.set_resizable(params.is_resizable);
    cfg.set_visible(params.show);
    cfg
}

struct UnknownLayout;

impl PlatformKeyboardLayout for UnknownLayout {
    fn id(&self) -> &str {
        "unknown"
    }

    fn name(&self) -> &str {
        "Unknown"
    }
}
