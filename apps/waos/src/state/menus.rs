//! The menus on the main thread, over Waft's: WaOS's own menu bar (`logic::menu_bar`), set as
//! WaOS starts; the context menus programs open at their views in WaOS's own windows; and the
//! programs' tray icons, each answered once Waft has made it, with the menus it offers, and what
//! the user does to it reported to its program through the listener Waft's binding keeps for the
//! icon. Each is there only where Waft's platform has the place.
//!
//! A program's menu bar is never WaOS's: on macOS it is its app's, as its context menus are
//! (`logic::macos_shell`), and the other desktops have no menu bar. Its tray icons stay WaOS's
//! everywhere, belonging to no window.
//!
//! The invariant: every menu opened is answered once it closes, and at once with none where none
//! could open; every icon asked for is answered once Waft has made it or refused it, and an icon
//! whose program no longer waits for it is let go.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures::FutureExt;
use futures::channel::oneshot;
use waft::ui::{
    Offset, Platform, PopupMenuFuture, TrayIcon, TrayIconError as WaftIconError, TrayIconEvent,
};
use waft::{App, Entity, WidgetsBinding};
use waos_engine::bindings::wasdk::platform::menus::{self, Image, MenuEntry, TrayIconError};
use waos_engine::bindings::wasdk::platform::views::ViewId;
use waos_engine::bindings::wasdk::platform::windows::Point;
use waos_engine::{
    AppInstance, MenuChosenFuture, ShellAttachedMenu, ShellContextMenus, ShellMenuAtIcon,
    ShellTrayIcon, ShellTrayIcons, TrayIconAddFuture, TrayIconReports,
};
use waos_program_window::{waft_image, waft_menu};

use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use crate::logic::menu_bar::waos_bar;
use crate::state::ViewWindows;
use waos_program_window::{AppEntity, serve_on_main_thread};

/// The id the app gives each tray icon a program adds, which its calls carry.
type IconKey = u64;

/// Waft's menus, served to the engine as its shell's.
pub(crate) struct Menus {
    shell: WaftMenus,
    calls: ThreadBoundCalls<AppEntity<ShownMenus>>,
    has_context_menus: bool,
    has_tray: bool,
}

impl Menus {
    /// Waft's menus on `platform`, to serve to the engine.
    pub(crate) fn of(platform: &dyn Platform) -> Menus {
        let (shown, calls) = ThreadBound::new();
        Menus {
            shell: WaftMenus {
                shown,
                last_icon: Arc::default(),
            },
            calls,
            has_context_menus: platform.popup_menus().is_some(),
            has_tray: platform.tray_icons().is_some(),
        }
    }

    /// The context menus at the programs' views in WaOS's own windows, as the engine's shell has
    /// them; none where Waft's platform has none.
    pub(crate) fn context_menus(&self) -> Option<Box<dyn ShellContextMenus>> {
        self.has_context_menus
            .then(|| Box::new(self.shell.clone()) as Box<dyn ShellContextMenus>)
    }

    /// The tray, as the engine's shell has it; none where Waft's platform has none.
    pub(crate) fn tray_icons(&self) -> Option<Box<dyn ShellTrayIcons>> {
        self.has_tray
            .then(|| Box::new(self.shell.clone()) as Box<dyn ShellTrayIcons>)
    }

    /// From now on, WaOS's own bar is shown, where Waft's platform has a menu bar, and the
    /// programs' calls are carried out through Waft's menus, a context menu at a view of
    /// `view_windows`.
    pub(crate) fn serve(self, app: &mut App, view_windows: Entity<ViewWindows>) {
        if let Some(menu_bar) = app.platform().menu_bar() {
            menu_bar.set_menus(&waos_bar());
        }
        let shown = app.new_entity(|_| ShownMenus {
            view_windows,
            icons: HashMap::new(),
        });
        let shown = AppEntity::new(app, shown);
        serve_on_main_thread(app, self.calls, shown);
    }
}

/// Waft's menus, as the engine reaches them from a program's thread: every call is posted to the
/// main thread, a menu answered with the item chosen once it closes, an icon once Waft has made
/// it; at once, with none, where WaOS is quitting. Every clone reaches the same.
#[derive(Clone)]
struct WaftMenus {
    shown: ThreadBound<AppEntity<ShownMenus>>,
    last_icon: Arc<AtomicU64>,
}

impl ShellContextMenus for WaftMenus {
    fn show(
        &self,
        program: &AppInstance,
        view: ViewId,
        x: f64,
        y: f64,
        entries: &[MenuEntry],
    ) -> MenuChosenFuture {
        let (program, entries) = (program.clone(), entries.to_vec());
        let chosen = self.shown.call_then(move |shown| {
            let opened = shown
                .with(|app, shown| open_context_menu(app, shown, &program, view, (x, y), &entries));
            closed(opened)
        });
        Box::pin(chosen.map(|chosen| chosen.unwrap_or(None)))
    }
}

impl ShellTrayIcons for WaftMenus {
    fn add(
        &self,
        _program: &AppInstance,
        image: &Image,
        tooltip: Option<&str>,
        reports: TrayIconReports,
    ) -> TrayIconAddFuture {
        let icon = self.last_icon.fetch_add(1, Ordering::Relaxed) + 1;
        let (added, answered) = oneshot::channel();
        let (image, tooltip) = (image.clone(), tooltip.map(str::to_owned));
        let posted = self.shown.post(move |shown| {
            shown.with(|app, shown| {
                add_icon(
                    app,
                    shown,
                    icon,
                    (&image, tooltip.as_deref()),
                    reports,
                    added,
                );
            });
        });
        if posted.is_err() {
            tracing::info!("WaOS is quitting: a tray icon is not added");
        }
        let shown = self.shown.clone();
        Box::pin(answered.map(move |added| {
            let offers = added.unwrap_or_else(|_| Err(quitting()))?;
            let icon = WaftTrayIcon {
                icon,
                shown,
                offers,
            };
            Ok(Box::new(icon) as Box<dyn ShellTrayIcon>)
        }))
    }
}

/// The menus a tray icon Waft made offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IconMenus {
    /// One the system opens by itself: macOS's on a click, Linux's when the desktop decides.
    attached: bool,
    /// One the app opens at the icon: macOS's and Windows'.
    at_icon: bool,
}

/// Why an icon asked for while WaOS quits is not there.
fn quitting() -> TrayIconError {
    TrayIconError::Failed("WaOS is quitting".to_owned())
}

/// One tray icon, as the engine holds it: its calls are posted to the main thread in the order
/// made, and its removal last, as it drops.
struct WaftTrayIcon {
    icon: IconKey,
    shown: ThreadBound<AppEntity<ShownMenus>>,
    /// The menus it offers, as Waft's icon said.
    offers: IconMenus,
}

impl WaftTrayIcon {
    /// Asks `request` of Waft's icon on the main thread, while Waft holds it.
    fn post(&self, request: impl FnOnce(&dyn TrayIcon) + Send + 'static) {
        let icon = self.icon;
        let posted = (self.shown).post(move |shown| {
            shown.with(|app, shown| on_icon(app, shown, icon, request));
        });
        if posted.is_err() {
            tracing::info!("WaOS is quitting: a tray icon's call goes nowhere");
        }
    }
}

impl ShellTrayIcon for WaftTrayIcon {
    fn set_image(&self, image: &Image) {
        let image = image.clone();
        self.post(move |waft| waft.set_image(&waft_image(&image)));
    }

    fn set_tooltip(&self, tooltip: Option<&str>) {
        let tooltip = tooltip.map(str::to_owned);
        self.post(move |waft| waft.set_tooltip(tooltip.as_deref()));
    }

    fn attached_menu(&self) -> Option<&dyn ShellAttachedMenu> {
        self.offers
            .attached
            .then_some(self as &dyn ShellAttachedMenu)
    }

    fn menu_at_icon(&self) -> Option<&dyn ShellMenuAtIcon> {
        self.offers.at_icon.then_some(self as &dyn ShellMenuAtIcon)
    }
}

impl ShellAttachedMenu for WaftTrayIcon {
    fn set(&self, entries: &[MenuEntry]) {
        let entries = entries.to_vec();
        self.post(move |waft| {
            if let Some(menu) = waft.attached_menu() {
                menu.set_menu(&waft_menu(&entries));
            }
        });
    }
}

impl ShellMenuAtIcon for WaftTrayIcon {
    fn show(&self, entries: &[MenuEntry]) -> MenuChosenFuture {
        let (icon, entries) = (self.icon, entries.to_vec());
        let chosen = self.shown.call_then(move |shown| {
            let opened = shown.with(|app, shown| {
                on_icon(app, shown, icon, |waft| {
                    let menu = waft.menu_at_icon()?;
                    Some(menu.show(&waft_menu(&entries)))
                })
            });
            closed(opened.flatten())
        });
        Box::pin(chosen.map(|chosen| chosen.unwrap_or(None)))
    }
}

impl Drop for WaftTrayIcon {
    fn drop(&mut self) {
        let icon = self.icon;
        let removed = self
            .shown
            .post(move |shown| shown.with(|app, shown| remove_icon(app, shown, icon)));
        if removed.is_err() {
            tracing::info!("WaOS is quitting: a tray icon's removal goes nowhere");
        }
    }
}

/// What the menus keep on the main thread.
struct ShownMenus {
    /// WaOS's own windows, at whose views the programs' context menus open.
    view_windows: Entity<ViewWindows>,
    /// The programs' tray icons, as Waft holds them.
    icons: HashMap<IconKey, Box<dyn TrayIcon>>,
}

/// Opens `entries` at `at`, in the physical pixels of `program`'s view `view`; none where the view
/// is gone.
fn open_context_menu(
    app: &mut App,
    shown: &Entity<ShownMenus>,
    program: &AppInstance,
    view: ViewId,
    (x, y): (f64, f64),
    entries: &[MenuEntry],
) -> Option<PopupMenuFuture> {
    let view_windows = shown.read(app).view_windows.clone();
    let (waft_view, ratio) = view_windows
        .read(app)
        .waft_view_of(app, |shown, shown_view| {
            shown == program && shown_view.id() == view
        })?;
    let at = Offset::new(x / ratio, y / ratio);
    let platform = app.platform();
    Some(
        platform
            .popup_menus()?
            .show(waft_view, at, &waft_menu(entries)),
    )
}

/// The item chosen in `opened` once it closes; at once none when no menu opened.
async fn closed(opened: Option<PopupMenuFuture>) -> Option<u32> {
    match opened {
        Some(opened) => opened.await,
        None => None,
    }
}

/// Adds the icon `icon`, showing `image` under `tooltip`, to Waft's tray, and answers `added`
/// once Waft has made it, with the menus it offers, or with why it did not; from then on what
/// happens to it is reported into `reports`. An icon whose program no longer waits for it is
/// dropped at once.
fn add_icon(
    app: &mut App,
    shown: &Entity<ShownMenus>,
    icon: IconKey,
    (image, tooltip): (&menus::Image, Option<&str>),
    reports: TrayIconReports,
    added: oneshot::Sender<Result<IconMenus, TrayIconError>>,
) {
    let platform = app.platform();
    let Some(tray) = platform.tray_icons() else {
        let _ = added.send(Err(TrayIconError::Failed("no tray".to_owned())));
        return;
    };
    let adding = tray.add(&waft_image(image), tooltip);
    let shown = shown.clone();
    app.spawn(async move |cx| {
        let answer = match adding.await {
            Ok(waft) => cx.update(|app| Ok(keep_icon(app, &shown, icon, waft, reports))),
            Err(WaftIconError::Failed(reason)) => Err(TrayIconError::Failed(reason)),
        };
        if added.send(answer).is_err() {
            cx.update(|app| remove_icon(app, &shown, icon));
        }
    });
}

/// Keeps Waft's icon `waft` as the program's `icon`, its events reported into `reports`, and
/// answers the menus it offers.
fn keep_icon(
    app: &mut App,
    shown: &Entity<ShownMenus>,
    icon: IconKey,
    waft: Box<dyn TrayIcon>,
    reports: TrayIconReports,
) -> IconMenus {
    let menus = IconMenus {
        attached: waft.attached_menu().is_some(),
        at_icon: waft.menu_at_icon().is_some(),
    };
    WidgetsBinding::instance(app).add_tray_icon_listener(
        app,
        waft.id(),
        std::rc::Rc::new(move |_app, event| report(&reports, event)),
    );
    shown.update(app, |shown, _| shown.icons.insert(icon, waft));
    menus
}

/// Removes the program's icon `icon` from Waft's tray, its events heard no more.
fn remove_icon(app: &mut App, shown: &Entity<ShownMenus>, icon: IconKey) {
    let Some(removed) = shown.update(app, |shown, _| shown.icons.remove(&icon)) else {
        return;
    };
    WidgetsBinding::instance(app).remove_tray_icon_listener(app, removed.id());
}

/// Asks `request` of Waft's icon `icon`; none once it is removed.
fn on_icon<R>(
    app: &App,
    shown: &Entity<ShownMenus>,
    icon: IconKey,
    request: impl FnOnce(&dyn TrayIcon) -> R,
) -> Option<R> {
    let shown = shown.read(app);
    shown.icons.get(&icon).map(|icon| request(icon.as_ref()))
}

/// `event`, as the program hears it.
fn report(reports: &TrayIconReports, event: TrayIconEvent) {
    let at = |position: Offset| Point {
        x: position.dx(),
        y: position.dy(),
    };
    let event = match event {
        TrayIconEvent::Activated { position } => menus::TrayIconEvent::Activated(at(position)),
        TrayIconEvent::ContextMenuRequested { position } => {
            menus::TrayIconEvent::ContextMenuRequested(at(position))
        }
        TrayIconEvent::SecondaryActivated { position } => {
            menus::TrayIconEvent::SecondaryActivated(at(position))
        }
        TrayIconEvent::DoubleClicked => menus::TrayIconEvent::DoubleClicked,
        TrayIconEvent::Scrolled { delta } => menus::TrayIconEvent::Scrolled(delta),
        TrayIconEvent::MenuSelected(id) => return reports.attached_menu_chosen(id),
    };
    reports.event(event);
}
