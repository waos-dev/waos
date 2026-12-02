//! The library at a phone's size, in Cupertino's widgets: the page the library is on, under an app
//! of its own: the home, getting programs, or a settings page, the global one or a program's, each
//! pushed over the home with a way back to it, as iOS slides a page in and swipes it back; and,
//! where the library shows its own questions, what it asks or says as an alert over them.
//!
//! What it shows is the library's, read by the widget that holds the pages, which hands each page
//! and the alert their values.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Builder, Clip, EdgeInsetsGeometry, Entity, Handle, HeroController,
    HeroControllerScope, Icon, IntoWidget, Listener, MainAxisSize, MediaQuery, Navigator, PageRef,
    Ref, Row, State, StateData, StatefulWidget, StatelessWidget, Text, WidgetRef,
};
use waft_cupertino::{CupertinoApp, CupertinoButton, CupertinoIcons, CupertinoPage};
use waos_package::ProgramId;

use super::app_store::cupertino::CupertinoAppStore;
use super::app_store::cupertino_app_page::CupertinoAppPage;
use super::app_store::{StorePlaces, app_page};
use super::home::HomeApps;
use super::home::cupertino::CupertinoHome;
use super::icon_actions::cupertino::show_icon_actions;
use super::questions::cupertino::CupertinoAsked;
use super::questions::{confirm, dismiss, learn_more, said_now};
use super::recording::recording_said;
use super::settings::cupertino::CupertinoSettings;
use super::settings::cupertino_general::CupertinoGeneralSettings;
use super::settings::cupertino_root::{CupertinoPermissions, CupertinoSettingsRoot};
use super::settings::{GeneralSettings, PageSettings, SettingsRoot, permission_defaults};
use super::{back_once_removed, page_key, words};
use super::{install, library_call, library_listener, settings_callbacks, store_callbacks};
use crate::state::library::{Library, LibraryPage, SettingsPage};
use crate::state::recordings::Recordings;

/// The library in Cupertino's widgets.
#[derive(Debug)]
pub(crate) struct CupertinoLibrary {
    pub(crate) library: Entity<Library>,
    pub(crate) recordings: Entity<Recordings>,
    /// Whether the library shows what it asks over itself; not where what holds it shows that over
    /// more, as the deck does.
    pub(crate) questions_here: bool,
}

impl StatelessWidget for CupertinoLibrary {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let home = LibraryPages {
            library: self.library.clone(),
            recordings: self.recordings.clone(),
            questions_here: self.questions_here,
        };
        CupertinoApp::new()
            .title(words::HOME_TITLE)
            .home(home)
            .into_widget()
    }
}

/// The library's pages in Cupertino's navigator, with what the library asks or says as an alert
/// over them where it shows that itself: it reads the library, and hands each page and the alert
/// their values.
#[derive(Clone, Debug)]
struct LibraryPages {
    library: Entity<Library>,
    recordings: Entity<Recordings>,
    questions_here: bool,
}

impl StatelessWidget for LibraryPages {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let shown = self.library.read(app).page().clone();
        let pages = CupertinoPages {
            pages: shown
                .stacked()
                .into_iter()
                .map(|page| (page.clone(), self.content(app, context, page)))
                .collect(),
            on_back: library_listener(&self.library, Library::go_back),
        };
        if !self.questions_here {
            return pages.into_widget();
        }
        let (yes, no, more) = (
            self.library.clone(),
            self.library.clone(),
            self.library.clone(),
        );
        CupertinoAsked {
            said: said_now(self.library.read(app)),
            on_dismiss: Listener::new(move |app| dismiss(&no, app)),
            on_confirm: Listener::new(move |app| confirm(&yes, app)),
            on_learn_more: Listener::new(move |app| learn_more(&more, app)),
            child: pages.into_widget(),
        }
        .into_widget()
    }
}

/// The library's `pages`, the home first and the page the library is on last, as a navigator of
/// Cupertino's pages. A change of page slides in or out as iOS's do, the navigation bars' titles
/// moving between them, and a swipe back from the page on top tells `on_back`. It clips nothing,
/// as an app's root navigator doesn't: it spans the screen's width and a page slides in
/// sideways, so what a clip would cut is off the screen already.
#[derive(Clone)]
pub(crate) struct CupertinoPages {
    pub(crate) pages: Vec<(LibraryPage, WidgetRef)>,
    pub(crate) on_back: Listener,
}

impl fmt::Debug for CupertinoPages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pages: Vec<&LibraryPage> = self.pages.iter().map(|(page, _)| page).collect();
        f.debug_struct("CupertinoPages")
            .field("pages", &pages)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for CupertinoPages {
    type State = CupertinoPagesState;

    fn create_state(&self) -> CupertinoPagesState {
        CupertinoPagesState {
            state: StateData::new(),
            hero_controller: None,
        }
    }
}

/// The navigator's own hero controller, which moves the navigation bars' titles between pages: a
/// navigator inside an app has none of the app's, so it makes one, as Cupertino's tab view does.
pub(crate) struct CupertinoPagesState {
    state: StateData<CupertinoPages>,
    hero_controller: Option<Ref<HeroController>>,
}

impl State for CupertinoPagesState {
    type Widget = CupertinoPages;
    waft_widgets::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let hero_controller = CupertinoApp::create_cupertino_hero_controller(app);
        app.get_mut(self).hero_controller = Some(hero_controller);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(hero_controller) = app.get_mut(self).hero_controller.take() {
            hero_controller.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, _context: BuildContext) -> WidgetRef {
        let widget = self.widget(app).clone();
        let pages: Vec<PageRef> = (widget.pages.iter())
            .map(|(page, content)| {
                Rc::new(CupertinoPage::new(content.clone()).key(page_key(page))) as PageRef
            })
            .collect();
        let navigator = Navigator::new().clip_behavior(Clip::None).pages(pages);
        let navigator = match widget.pages.last() {
            Some((on_top, _)) => {
                navigator.on_did_remove_page(back_once_removed(on_top, widget.on_back.clone()))
            }
            None => navigator,
        };
        let hero_controller = app
            .get(self)
            .hero_controller
            .clone()
            .expect("init_state makes the controller");
        HeroControllerScope::new(hero_controller, navigator).into_widget()
    }
}

impl LibraryPages {
    /// What `page` shows.
    fn content(&self, app: &mut App, context: BuildContext, page: LibraryPage) -> WidgetRef {
        let library = self.library.clone();
        match page {
            LibraryPage::Home => {
                let held = library.clone();
                CupertinoHome {
                    apps: HomeApps::of(library.read(app)),
                    recording: recording_said(self.recordings.read(app)),
                    on_open: library_call(&library, |library, id: ProgramId, cx| {
                        library.open(&id, cx);
                    }),
                    on_show_actions: Rc::new(move |app, id: ProgramId| {
                        show_icon_actions(app, context, &held, &id);
                    }),
                    on_show_page: library_call(&library, Library::show_page),
                }
                .into_widget()
            }
            LibraryPage::AppStore => CupertinoAppStore {
                places: StorePlaces::of(library.read(app)),
                callbacks: store_callbacks(&library, app, context),
            }
            .into_widget(),
            LibraryPage::App(id) => CupertinoAppPage {
                page: app_page(library.read(app), &id),
                on_back: library_listener(&library, Library::go_back),
                on_open: library_call(&library, |library, id: ProgramId, cx| library.open(&id, cx)),
                on_install: install(&library),
                on_remove: library_call(&library, |library, id: ProgramId, cx| {
                    library.ask_to_remove(&id, cx);
                }),
            }
            .into_widget(),
            LibraryPage::Settings(page) => self.settings(app, page),
        }
    }

    /// What the settings page `page` shows.
    fn settings(&self, app: &mut App, page: SettingsPage) -> WidgetRef {
        let callbacks = settings_callbacks(&self.library, &page);
        let library = self.library.read(app);
        match page {
            SettingsPage::Root => CupertinoSettingsRoot {
                root: SettingsRoot::of(library, app),
                callbacks,
            }
            .into_widget(),
            SettingsPage::General => CupertinoGeneralSettings {
                settings: GeneralSettings::of(library, app),
                callbacks,
            }
            .into_widget(),
            SettingsPage::Permissions => CupertinoPermissions {
                defaults: permission_defaults(library),
                callbacks,
            }
            .into_widget(),
            page => CupertinoSettings {
                page: PageSettings::on(library, app, page),
                callbacks,
            }
            .into_widget(),
        }
    }
}

/// What `build` makes of how far down the page's navigation bar, and the system's bar above it,
/// reach: the top padding `CupertinoPageScaffold` reports to what is inside it, so a page under a
/// translucent bar starts below it and scrolls beneath it.
pub(crate) fn under_bar(build: impl Fn(f64) -> WidgetRef + 'static) -> WidgetRef {
    Builder::new(move |app, context| build(MediaQuery::padding_of(app, context).top)).into_widget()
}

/// What `build` makes of how far the page's navigation bar reaches down and what the system
/// keeps at the foot of the screen, its home indicator or a tab bar, reaches up: the padding the
/// scaffolds report to what is inside them, so a page under translucent bars starts and ends
/// clear of them and scrolls beneath them, inside the view's safe area as Flutter's `SafeArea`
/// keeps a page.
pub(crate) fn between_bars(build: impl Fn(f64, f64) -> WidgetRef + 'static) -> WidgetRef {
    Builder::new(move |app, context| {
        let padding = MediaQuery::padding_of(app, context);
        build(padding.top, padding.bottom)
    })
    .into_widget()
}

/// The navigation bar's way back to the home, named after it, as iOS names a back button after
/// the page it goes back to; a tap tells `back`.
pub(crate) fn back_to_home(back: &Listener) -> WidgetRef {
    back_to_page_beneath(back, words::HOME_TITLE)
}

/// The navigation bar's way back to the page the one shown was opened over, which `named` names;
/// a tap tells `back`.
pub(crate) fn back_to_page_beneath(back: &Listener, named: &str) -> WidgetRef {
    let back = back.clone();
    let label = Row::new()
        .main_axis_size(MainAxisSize::Min)
        .spacing(2.0)
        .children([
            Icon::new(Some(CupertinoIcons::back())).into_widget(),
            Text::new(named).into_widget(),
        ]);
    CupertinoButton::new(label.into_widget(), Some(back))
        .padding(EdgeInsetsGeometry::all(0.0))
        .into_widget()
}
