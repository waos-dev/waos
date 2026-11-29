//! The library at a desktop's or a tablet's size, in Fluent's controls (waft-winui): the page the
//! library is on, on Fluent's solid background: the home, its own or the one it is given, as the
//! desktop's launcher gives its search row over the grid, getting programs, or a settings page,
//! the global one or a program's, each with Back to the home, entering over the home and leaving
//! it as WinUI's `Frame` navigates; and, where the library shows its own questions, what it asks
//! or says as a dialog over them. Escape does `dismissed`, where given.
//!
//! What it shows is the library's, read by the widget that holds the pages, which hands each page
//! and the dialog their values.

use std::rc::Rc;

use waft::{
    App, BuildContext, ColoredBox, Entity, Focus, IntoWidget, KeyEventResult, Listener, Navigator,
    PageRef, StatelessWidget, WidgetRef, WidgetsApp,
};
use waft_services::{KeyEvent, LogicalKeyboardKey};
use waft_widgets::{PageRouteBuilder, RouteSettingsRef};
use waft_winui::{AccentPalette, FluentRoutePage, ThemeResources};
use waos_package::ProgramId;

use super::app_store::fluent::FluentAppStore;
use super::app_store::fluent_app_page::FluentAppPage;
use super::app_store::{StorePlaces, app_page};
use super::home::fluent::FluentHome;
use super::questions::fluent::FluentAsked;
use super::questions::{confirm, dismiss, said_now};
use super::settings::fluent::FluentSettings;
use super::settings::fluent_general::FluentGeneralSettings;
use super::settings::fluent_root::{FluentPermissions, FluentSettingsRoot};
use super::{back_once_removed, page_key, words};
use super::{
    fluent_home_body, install, library_call, library_listener, program_name, store_callbacks,
};
use crate::logic::setting_changes::SettingsOf;
use crate::state::library::{Library, LibraryPage, SettingsPage};
use crate::state::recordings::Recordings;

/// The library in Fluent's controls; Escape in it does `dismissed`, where given.
#[derive(Debug)]
pub(crate) struct FluentLibrary {
    pub(crate) library: Entity<Library>,
    pub(crate) recordings: Entity<Recordings>,
    pub(crate) dismissed: Option<Listener>,
    /// Whether the library shows what it asks over itself; not where what holds it shows that over
    /// more, as the deck does.
    pub(crate) questions_here: bool,
    /// What the home shows in place of the title bar over the grid, where given.
    pub(crate) home: Option<WidgetRef>,
}

impl StatelessWidget for FluentLibrary {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let home = LibraryPages {
            library: self.library.clone(),
            recordings: self.recordings.clone(),
            dismissed: self.dismissed.clone(),
            questions_here: self.questions_here,
            home: self.home.clone(),
        };
        fluent_app(home.into_widget())
    }
}

/// `home` under an app of Fluent's controls, as the library's pages are shown.
pub(crate) fn fluent_app(home: WidgetRef) -> WidgetRef {
    WidgetsApp::new(AccentPalette::default().base)
        .title(words::HOME_TITLE)
        .debug_show_checked_mode_banner(false)
        .page_route_builder(|app, settings, builder| {
            let route = PageRouteBuilder::new(
                app,
                Rc::new(move |app, context, _, _| builder(app, context)),
            )
            .settings(app, RouteSettingsRef::Settings(settings.clone()));
            route.into_erased()
        })
        .home(home)
        .into_widget()
}

/// The library's pages, as a navigator of Fluent's pages: the home, and the page the library is on
/// over it, each on Fluent's background, with what the library asks or says as a dialog over them
/// where it shows that itself. A change of page enters or leaves as WinUI's `Frame` navigates.
/// It reads the library, and hands each page and the dialog their values.
#[derive(Debug)]
struct LibraryPages {
    library: Entity<Library>,
    recordings: Entity<Recordings>,
    dismissed: Option<Listener>,
    questions_here: bool,
    home: Option<WidgetRef>,
}

impl StatelessWidget for LibraryPages {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let pages = self.navigator(app, context);
        if !self.questions_here {
            return pages;
        }
        let (yes, no) = (self.library.clone(), self.library.clone());
        FluentAsked {
            said: said_now(self.library.read(app)),
            on_dismiss: Listener::new(move |app| dismiss(&no, app)),
            on_confirm: Listener::new(move |app| confirm(&yes, app)),
            child: pages,
        }
        .into_widget()
    }
}

impl LibraryPages {
    /// The navigator of the pages, with the keys of whichever page has the focus.
    fn navigator(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let shown = self.library.read(app).page().clone();
        let pages: Vec<PageRef> = shown
            .stacked()
            .into_iter()
            .map(|page| self.page(app, context, page))
            .collect();
        let on_back = library_listener(&self.library, Library::go_back);
        let navigator = Navigator::new()
            .pages(pages)
            .on_did_remove_page(back_once_removed(&shown, on_back));
        // Above the navigator, as an app's shortcuts are, so a key from whichever page has the
        // focus reaches it.
        let keys = Focus::new(navigator).autofocus(true);
        match self.dismissed.clone() {
            Some(dismissed) => keys
                .on_key_event(Rc::new(move |app, _, event| {
                    escape_does(&dismissed, app, event)
                }))
                .into_widget(),
            None => keys.into_widget(),
        }
    }

    /// The navigator's page that shows `page`, on Fluent's background.
    fn page(&self, app: &mut App, context: BuildContext, page: LibraryPage) -> PageRef {
        let background = ThemeResources::of(app, context).solid_background_fill_color_base;
        let key = page_key(&page);
        let shown = ColoredBox::new(background).child(self.content(app, context, page));
        Rc::new(FluentRoutePage::new(shown).key(key))
    }

    /// What `page` shows.
    fn content(&self, app: &mut App, context: BuildContext, page: LibraryPage) -> WidgetRef {
        let library = self.library.clone();
        match page {
            LibraryPage::Home => self.home.clone().unwrap_or_else(|| {
                FluentHome {
                    body: fluent_home_body(&library, &self.recordings, app),
                }
                .into_widget()
            }),
            LibraryPage::AppStore => FluentAppStore {
                places: StorePlaces::of(library.read(app)),
                callbacks: store_callbacks(&library, app, context),
            }
            .into_widget(),
            LibraryPage::App(id) => FluentAppPage {
                page: app_page(library.read(app), &id),
                on_back: library_listener(&library, Library::go_back),
                on_open: library_call(&library, |library, id: ProgramId, cx| library.open(&id, cx)),
                on_install: install(&library),
            }
            .into_widget(),
            LibraryPage::Settings(SettingsPage::Root) => {
                FluentSettingsRoot { library }.into_widget()
            }
            LibraryPage::Settings(SettingsPage::General) => {
                FluentGeneralSettings { library }.into_widget()
            }
            LibraryPage::Settings(SettingsPage::Permissions) => {
                FluentPermissions { library }.into_widget()
            }
            LibraryPage::Settings(SettingsPage::Permission(only)) => FluentSettings {
                program_name: None,
                library,
                of: SettingsOf::Global,
                only: Some(only),
                detail: None,
            }
            .into_widget(),
            LibraryPage::Settings(SettingsPage::App(id)) => {
                let of = SettingsOf::Program(id);
                FluentSettings {
                    program_name: program_name(&library, &of, app),
                    library,
                    of,
                    only: None,
                    detail: None,
                }
                .into_widget()
            }
            LibraryPage::Settings(SettingsPage::AppPermission(id, only)) => {
                let of = SettingsOf::Program(id);
                FluentSettings {
                    program_name: program_name(&library, &of, app),
                    library,
                    of,
                    only: Some(only),
                    detail: None,
                }
                .into_widget()
            }
            LibraryPage::Settings(SettingsPage::AppDetail(id, detail)) => {
                let of = SettingsOf::Program(id);
                FluentSettings {
                    program_name: program_name(&library, &of, app),
                    library,
                    of,
                    only: None,
                    detail: Some(detail),
                }
                .into_widget()
            }
        }
    }
}

/// Escape pressed does `dismissed`; every other key goes on.
fn escape_does(dismissed: &Listener, app: &mut App, event: &KeyEvent) -> KeyEventResult {
    if matches!(event, KeyEvent::Down(_)) && event.logical_key() == LogicalKeyboardKey::ESCAPE {
        dismissed.call(app);
        KeyEventResult::Handled
    } else {
        KeyEventResult::Ignored
    }
}
