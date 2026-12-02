//! The library's widgets, over the one library state: the library in a window, in the layout its
//! width takes (`logic::library_layout`), Fluent's or Cupertino's. Each screen is a module of its
//! own, with a submodule per control set and what is not about controls shared above them: the
//! home of program icons (`home`), an icon's actions (`icon_actions`), getting programs
//! (`app_store`), what the library asks or says, as a dialog over what shows (`questions`), and
//! the settings pages (`settings`); with a program's icon (`program_icon`), how far an install is
//! (`install_progress`), the banner of who records (`recording`), and the words every layout says
//! (`words`).
//!
//! Each page takes the values it shows and callbacks for what it does, as a Flutter widget takes
//! its data and `onPressed`; the widget that holds the library's pages in a layout reads the
//! library and hands each page its values (`LibraryPages`, in `fluent` and `cupertino`), with the
//! library's calls as the callbacks ([`library_call`]).
//!
//! The invariant: every layout shows the same state and changes it through the same calls; what a
//! layout keeps of its own is only what the user is typing and where they are in it, which a
//! change of layout drops. Only the readers know the library.

pub(crate) mod app_store;
mod category_chips;
pub(crate) mod cupertino;
pub(crate) mod fluent;
pub(crate) mod home;
pub(crate) mod icon_actions;
pub(crate) mod install_progress;
pub(crate) mod program_icon;
pub(crate) mod questions;
pub(crate) mod recording;
pub(crate) mod search_field;
mod settings;
#[cfg(test)]
mod tests;
pub(crate) mod words;

use std::rc::Rc;

use waft::{
    App, BuildContext, Context, Entity, IntoWidget, KeyRef, Listener, MediaQuery, PageRef,
    StatelessWidget, ValueChanged, ValueKey, View, WidgetRef,
};
use waos::sources::Source;
use waos_package::{Category, ProgramId};

use crate::logic::app_store::{AppStorePlace, CatalogApp};
use crate::state::library::picks_packages;
use app_store::StoreCallbacks;
use settings::{AppAction, SettingsCallbacks};

use crate::logic::library_layout::LibraryLayout;
use crate::logic::setting_changes::{SettingChange, SettingsOf};
use crate::logic::window_manager::LaunchContainer;
use crate::state::library::{Library, LibraryPage, SettingsPage};
use crate::state::recordings::Recordings;
use cupertino::CupertinoLibrary;
use fluent::FluentLibrary;
use home::HomeApps;
use home::fluent::FluentHomeBody;
use icon_actions::IconAction;
use recording::recording_said;

/// The library in a window, laid out for the window's width, with the programs recording.
#[derive(Clone, Debug)]
pub(crate) struct LaidOutLibrary {
    pub(crate) library: Entity<Library>,
    pub(crate) recordings: Entity<Recordings>,
    /// Whether the library shows what it asks over itself, as in the panel; not where what holds
    /// it shows that over more, as the deck shows it over the home and the tabs alike.
    pub(crate) questions_here: bool,
}

impl StatelessWidget for LaidOutLibrary {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let width = MediaQuery::size_of(app, context).width();
        let (library, recordings) = (self.library.clone(), self.recordings.clone());
        match LibraryLayout::for_width(width) {
            LibraryLayout::Fluent => FluentLibrary {
                library,
                recordings,
                dismissed: None,
                questions_here: self.questions_here,
                home: None,
            }
            .into_widget(),
            LibraryLayout::Cupertino => CupertinoLibrary {
                library,
                recordings,
                questions_here: self.questions_here,
            }
            .into_widget(),
        }
    }
}
/// The key of the navigator's page that shows `page`: the library's pages tell apart as the
/// library tells them, so a page given again updates the one shown.
fn page_key(page: &LibraryPage) -> KeyRef {
    ValueKey::new(page.clone()).into()
}

/// What a kit's navigator calls when it removes a page by itself, as a swipe back does: when the
/// page removed is `shown`, the one on top, `on_back` takes the library back to the page beneath,
/// so its pages no longer list the one removed, as the navigator asks.
fn back_once_removed(
    shown: &LibraryPage,
    on_back: Listener,
) -> impl Fn(&mut App, PageRef) + 'static {
    let shown = page_key(shown);
    move |app, removed| {
        if removed.key() == Some(&shown) {
            on_back.call(app);
        }
    }
}

/// A page's callback that has `library` do `call` with what the page hands over.
pub(crate) fn library_call<T: 'static>(
    library: &Entity<Library>,
    call: impl Fn(&mut Library, T, &mut Context<Library>) + 'static,
) -> ValueChanged<T> {
    let library = library.clone();
    Rc::new(move |app, value| library.update(app, |library, cx| call(library, value, cx)))
}

/// A page's callback that has `library` do `call`.
pub(crate) fn library_listener(
    library: &Entity<Library>,
    call: impl Fn(&mut Library, &mut Context<Library>) + 'static,
) -> Listener {
    let library = library.clone();
    Listener::new(move |app| library.update(app, |library, cx| call(library, cx)))
}

/// The home's body in Fluent's controls over what `library` has it show, with who records among
/// `recordings`, its callbacks the library's calls.
pub(crate) fn fluent_home_body(
    library: &Entity<Library>,
    recordings: &Entity<Recordings>,
    app: &App,
) -> FluentHomeBody {
    FluentHomeBody {
        apps: HomeApps::of(library.read(app)),
        recording: recording_said(recordings.read(app)),
        highlighted: None,
        on_open: library_call(library, |library, id: ProgramId, cx| library.open(&id, cx)),
        on_show_page: library_call(library, Library::show_page),
        on_category: library_call(library, |library, category: Option<Category>, cx| {
            library.show_category(category, cx);
        }),
        on_icon_action: icon_action(library),
    }
}

/// What an action chosen on an icon does: the library carries it out on the icon's app.
pub(crate) fn icon_action(library: &Entity<Library>) -> ValueChanged<(ProgramId, IconAction)> {
    let library = library.clone();
    Rc::new(move |app, (id, action): (ProgramId, IconAction)| {
        action.carry_out(&library, &id, app);
    })
}

/// What the store's controls do, as `library` does it; Install from file shows the system's file
/// picker on the window `context` builds in, where the system has one.
pub(crate) fn store_callbacks(
    library: &Entity<Library>,
    app: &App,
    context: BuildContext,
) -> StoreCallbacks {
    let on_install_from_file = picks_packages(app).then(|| {
        let parent = View::maybe_id_of(app, context);
        library_listener(library, move |library, cx| library.pick_package(parent, cx))
    });
    let adding = library.clone();
    StoreCallbacks {
        on_back: library_listener(library, Library::go_back),
        on_show_page: library_call(library, Library::show_page),
        on_place: library_call(library, |library, place: AppStorePlace, cx| {
            library.show_app_store_place(place, cx);
        }),
        on_search: library_call(library, |library, typed: String, cx| {
            library.search_app_store_for(&typed, cx);
        }),
        on_category: library_call(library, |library, category: Option<Category>, cx| {
            library.show_app_store_category(category, cx);
        }),
        on_source: library_call(library, |library, source: Option<Source>, cx| {
            library.show_app_store_source(source, cx);
        }),
        on_widen: library_listener(library, |library, cx| {
            library.widen_app_store(cx);
        }),
        on_install: install(library),
        on_update_all: library_listener(library, Library::update_all),
        on_add_source: Rc::new(move |app, typed: String| {
            adding.update(app, |library, cx| library.add_source(&typed, cx));
            adding.read(app).problem().is_none()
        }),
        on_remove_source: library_call(library, |library, source: Source, cx| {
            library.remove_source(&source, cx);
        }),
        on_install_from_file,
    }
}

/// What Get and Update do: `library` installs the app as its source lists it.
pub(crate) fn install(library: &Entity<Library>) -> ValueChanged<CatalogApp> {
    library_call(library, |library, app: CatalogApp, cx| {
        library.install_from(&app.source, &app.listed, cx);
    })
}

/// What the controls of the settings page `page` do, as `library` does it: a change is to the
/// settings the page shows, and what is done to an app is to the page's app.
pub(crate) fn settings_callbacks(
    library: &Entity<Library>,
    page: &SettingsPage,
) -> SettingsCallbacks {
    let of = match page {
        SettingsPage::App(id)
        | SettingsPage::AppPermission(id, _)
        | SettingsPage::AppDetail(id, _) => SettingsOf::Program(id.clone()),
        SettingsPage::Root
        | SettingsPage::General
        | SettingsPage::Permissions
        | SettingsPage::Permission(_) => SettingsOf::Global,
    };
    let (changing, changed) = (library.clone(), of.clone());
    let (acted_on, notified) = (library.clone(), of.clone());
    SettingsCallbacks {
        on_back: library_listener(library, Library::go_back),
        on_show_page: library_call(library, |library, page: SettingsPage, cx| {
            library.show_page(LibraryPage::Settings(page), cx);
        }),
        on_change: Rc::new(move |app, change: SettingChange| {
            changing.update(app, |library, cx| {
                library.change_settings(&changed, change, cx)
            });
            changing.read(app).problem().is_none()
        }),
        on_app_action: Rc::new(move |app, action: AppAction| {
            if let SettingsOf::Program(id) = &of {
                action.carry_out(&acted_on, id, app);
            }
        }),
        on_open_notification_settings: library_listener(library, move |library, cx| {
            if let SettingsOf::Program(id) = &notified {
                library.open_notification_settings(id, cx);
            }
        }),
        on_open_phone_files_page: library_listener(library, Library::open_phone_files_page),
        on_show_inside_waos: library_call(library, |library, in_tabs: bool, cx| {
            library.choose_container(LaunchContainer::tab_if(in_tabs), cx);
        }),
        on_keep_in_dock: library_call(library, Library::keep_in_dock),
        on_run_interpreted: library_call(library, Library::run_interpreted),
        on_learn_more: library_call(library, |library, link: &'static str, cx| {
            library.open_help(link, cx);
        }),
        #[cfg(desktop)]
        on_developer_access: library_call(library, Library::turn_developer_access),
        #[cfg(desktop)]
        on_show_pairing_code: library_listener(library, Library::show_pairing_code),
        #[cfg(desktop)]
        on_remove_paired_computer: library_call(library, |library, name: String, cx| {
            library.remove_paired_computer(&name, cx);
        }),
    }
}
