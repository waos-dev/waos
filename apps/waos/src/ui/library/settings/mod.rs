//! The library's settings, in each layout's controls: the first page, which leads to WaOS's own
//! settings, to the permissions apps follow by default, and to each app's; and those pages. What
//! they show is what they are handed, read from the library (`state::library::settings`) by
//! whoever reads it for them, and what they keep of their own is only what is being typed. What
//! the layouts share is here: what each page shows ([`SettingsRoot`], [`GeneralSettings`],
//! [`PageSettings`]), and what their controls do ([`SettingsCallbacks`]).

pub(crate) mod cupertino;
pub(crate) mod cupertino_general;
pub(crate) mod cupertino_root;
pub(crate) mod fluent;
pub(crate) mod fluent_general;
pub(crate) mod fluent_page;
pub(crate) mod fluent_root;

#[cfg(test)]
mod tests;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{App, Entity, Listener, ValueChanged};
use waos::permissions::Question;
use waos_package::ProgramId;

use crate::logic::app_store::CatalogApp;
#[cfg(desktop)]
use crate::logic::developer_access::Listening;
use crate::logic::native_code::CertificateShown;
#[cfg(desktop)]
use crate::logic::network_addresses::network_addresses;
use crate::logic::offers::Offer;
use crate::logic::permissions::Permission;
use crate::logic::setting_changes::{SettingChange, SettingsOf, ShownSettings};
use crate::logic::window_manager::LaunchContainer;
use crate::state::library::{AppDetail, DeniedBySystem, Library, SettingsPage};
use crate::state::shells::this_system::SIMULATED_CAMERA;
use crate::ui::library::app_store::source_name;
use crate::ui::library::words;
use waos_activity::Activity;
use waos_engine::FileDialog;

/// What the settings' first page shows: whether WaOS has settings of its own here, and the apps
/// installed, each leading to its page.
#[derive(Clone, Debug, Default)]
pub(crate) struct SettingsRoot {
    pub(crate) waos_has_settings: bool,
    pub(crate) apps: Vec<ListedApp>,
}

impl SettingsRoot {
    /// What `library` has the first page show.
    pub(crate) fn of(library: &Library, app: &App) -> SettingsRoot {
        SettingsRoot {
            waos_has_settings: waos_has_settings(library, app),
            apps: listed_apps(library),
        }
    }
}

/// What WaOS's own settings page shows: each setting this system offers the choice of, none for
/// one it does not.
#[derive(Clone, Debug, Default)]
pub(crate) struct GeneralSettings {
    /// Whether apps show inside WaOS, in the deck's tabs.
    pub(crate) in_tabs: Option<bool>,
    /// Whether WaOS is kept in the Dock or the taskbar.
    pub(crate) kept_in_dock: Option<bool>,
    /// Whether WaOS may reach the phone's files.
    pub(crate) phone_files_reachable: Option<bool>,
    /// Whether apps run interpreted, where WaOS cannot sign their native code.
    pub(crate) runs_interpreted: Option<bool>,
    /// The certificate that signs apps' code, where WaOS signs it; inside, none while there is
    /// none.
    pub(crate) signing_certificate: Option<Option<CertificateShown>>,
    /// Whether computers on the network may reach WaOS's dev server.
    #[cfg(desktop)]
    pub(crate) developer_access: Option<bool>,
    /// What developer access says it does, and whether WaOS listens.
    #[cfg(desktop)]
    pub(crate) developer_access_said: String,
    /// The code shown for a computer to pair with, while one is.
    #[cfg(desktop)]
    pub(crate) pairing_code: Option<String>,
    /// The names of the computers paired.
    #[cfg(desktop)]
    pub(crate) paired_computers: Vec<String>,
}

impl GeneralSettings {
    /// What `library` has WaOS's own settings page show.
    pub(crate) fn of(library: &Library, app: &App) -> GeneralSettings {
        GeneralSettings {
            in_tabs: (library.chosen_container(app)).map(|chosen| chosen == LaunchContainer::Tab),
            kept_in_dock: library.kept_in_dock(app),
            phone_files_reachable: library.phone_files_reachable(app),
            runs_interpreted: library.runs_interpreted_on(app),
            signing_certificate: library.signing_certificate(app),
            #[cfg(desktop)]
            developer_access: library.developer_access_on(app),
            #[cfg(desktop)]
            developer_access_said: developer_access_said(library.developer_listening(app)),
            #[cfg(desktop)]
            pairing_code: (library.pairing_code(app)).map(|code| code.as_str().to_owned()),
            #[cfg(desktop)]
            paired_computers: (library
                .paired_computers(app)
                .unwrap_or_default()
                .into_iter())
            .map(|computer| computer.name)
            .collect(),
        }
    }
}

/// What a settings page of the global settings or an app's shows: which settings it is of, and
/// those settings as WaOS has them, with what the page says beside them.
#[derive(Clone, Debug)]
pub(crate) struct PageSettings {
    pub(crate) of: SettingsOf,
    /// The app's name as its user knows it, or none on the global pages.
    pub(crate) app_name: Option<String>,
    /// The kind of permission whose settings alone the page shows, with the apps that set it
    /// otherwise: a kind's page, showing its default; none for an app's page, which shows all.
    pub(crate) only: Option<Permission>,
    /// What of the app's alone the page shows, on its page of it; none elsewhere.
    pub(crate) detail: Option<AppDetail>,
    /// The settings, or why they cannot be read.
    pub(crate) settings: Result<ShownSettings, String>,
    /// The defaults, which an app's choice among answers names as its first: "Ask (default)".
    pub(crate) defaults: Option<ShownSettings>,
    /// What the app did over the days kept, on an app's pages.
    pub(crate) activity: Option<Activity>,
    /// What the system keeps from the app, or from WaOS, whatever its answer in WaOS.
    pub(crate) denied: DeniedBySystem,
    /// What an app asked for, when it asked its user to change one of its switches here.
    pub(crate) switch_asked: Option<String>,
    /// On an app's own page, the app and what its page says of it; none on the pages under it.
    pub(crate) app: Option<AppInfo>,
    /// On a kind's page, the apps that set it otherwise than its default, each with what it set.
    pub(crate) set_otherwise: Vec<(ListedApp, String)>,
}

impl PageSettings {
    /// What `library` has the page of `of` show, `only` one kind of permission's or what of the
    /// app's alone is `detail`, where given.
    pub(crate) fn of(
        library: &Library,
        app: &App,
        of: SettingsOf,
        only: Option<Permission>,
        detail: Option<AppDetail>,
    ) -> PageSettings {
        let settings = library.settings(&of);
        let denied = (settings.as_ref())
            .map(|shown| library.denied_by_system(&of, shown, app))
            .unwrap_or_default();
        let app_name = match &of {
            SettingsOf::Program(id) => Some(
                (library.installed().iter())
                    .find(|program| program.manifest.id() == id)
                    .map_or_else(|| id.to_string(), |program| program.name()),
            ),
            SettingsOf::Global => None,
        };
        let app_info = match &of {
            SettingsOf::Program(id) if only.is_none() && detail.is_none() => app_info(library, id),
            _ => None,
        };
        let kind_page = only.filter(|_| of == SettingsOf::Global);
        PageSettings {
            activity: library.activity(&of),
            switch_asked: (library.switch_asked())
                .map(|asked| words::switch_asked(&asked.name, asked.switch)),
            set_otherwise: kind_page
                .map(|kind| set_otherwise(library, kind))
                .unwrap_or_default(),
            app: app_info,
            defaults: library.settings(&SettingsOf::Global).ok(),
            settings,
            denied,
            app_name,
            of,
            only,
            detail,
        }
    }

    /// What `library` has the settings page `page` show: a page of the global settings or of an
    /// app's, as `page` names it.
    pub(crate) fn on(library: &Library, app: &App, page: SettingsPage) -> PageSettings {
        let (of, only, detail) = match page {
            SettingsPage::Permission(only) => (SettingsOf::Global, Some(only), None),
            SettingsPage::AppPermission(id, only) => (SettingsOf::Program(id), Some(only), None),
            SettingsPage::AppDetail(id, detail) => (SettingsOf::Program(id), None, Some(detail)),
            SettingsPage::App(id) => (SettingsOf::Program(id), None, None),
            SettingsPage::Root | SettingsPage::General | SettingsPage::Permissions => {
                (SettingsOf::Global, None, None)
            }
        };
        PageSettings::of(library, app, of, only, detail)
    }
}

/// What a change to a page's settings calls, answering whether it was made, which empties a
/// field it was typed in, as Flutter's `ConfirmDismissCallback` answers whether to go on.
pub(crate) type ChangeSettingsCallback = Rc<dyn Fn(&mut App, SettingChange) -> bool>;

/// What the settings' controls do, on whichever of their pages.
#[derive(Clone)]
pub(crate) struct SettingsCallbacks {
    /// Back, to the page beneath.
    pub(crate) on_back: Listener,
    /// A row or a card that leads to another settings page.
    pub(crate) on_show_page: ValueChanged<SettingsPage>,
    /// A change to the settings of the page shown.
    pub(crate) on_change: ChangeSettingsCallback,
    /// What is done to the app of the page shown.
    pub(crate) on_app_action: ValueChanged<AppAction>,
    /// The button that opens the system's settings at the app's notifications.
    pub(crate) on_open_notification_settings: Listener,
    /// The button that opens the system's page where the user lets WaOS reach the phone's files.
    pub(crate) on_open_phone_files_page: Listener,
    /// Whether apps show inside WaOS.
    pub(crate) on_show_inside_waos: ValueChanged<bool>,
    /// Whether WaOS is kept in the Dock or the taskbar.
    pub(crate) on_keep_in_dock: ValueChanged<bool>,
    /// Whether apps run interpreted.
    pub(crate) on_run_interpreted: ValueChanged<bool>,
    /// A Learn More, which opens the page on waos.app it links to.
    pub(crate) on_learn_more: ValueChanged<&'static str>,
    /// Whether computers on the network may reach WaOS's dev server.
    #[cfg(desktop)]
    pub(crate) on_developer_access: ValueChanged<bool>,
    #[cfg(desktop)]
    pub(crate) on_show_pairing_code: Listener,
    /// The paired computer named, removed.
    #[cfg(desktop)]
    pub(crate) on_remove_paired_computer: ValueChanged<String>,
}

impl fmt::Debug for SettingsCallbacks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsCallbacks").finish_non_exhaustive()
    }
}

/// An installed app as the settings' first page lists it.
#[derive(Clone, Debug)]
pub(crate) struct ListedApp {
    pub(crate) id: ProgramId,
    pub(crate) name: String,
    /// Its icon, a PNG; none to show the default one.
    pub(crate) icon: Option<Arc<[u8]>>,
}

/// The apps `library` has installed, as the settings' first page lists them: in the order of
/// their names, whatever their case, as the home shows them.
fn listed_apps(library: &Library) -> Vec<ListedApp> {
    let mut apps: Vec<ListedApp> = library
        .installed()
        .iter()
        .map(|program| {
            let id = program.manifest.id();
            ListedApp {
                id: id.clone(),
                name: program.name(),
                icon: library.icon(id).cloned(),
            }
        })
        .collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// An installed app as its settings page says it over its settings: what it is, whether it
/// runs, and what can be done with it now.
#[derive(Clone, Debug)]
pub(crate) struct AppInfo {
    pub(crate) name: String,
    /// Its icon, a PNG; none to show the default one.
    pub(crate) icon: Option<Arc<[u8]>>,
    /// Its version, and the source that lists it where one does.
    pub(crate) version: String,
    /// What it is doing now, where that is worth saying: being installed anew, or running.
    pub(crate) status: Option<String>,
    pub(crate) actions: Vec<AppAction>,
}

/// What an app's settings page offers to do with the app.
#[derive(Clone, Debug)]
pub(crate) enum AppAction {
    Open,
    /// Installs the newer version a source lists, the app as that source lists it.
    Update(Box<CatalogApp>),
    /// Ends it, where the library closes the apps it opened.
    Close,
    /// Puts every permission it set otherwise back on its default.
    ResetPermissions,
    /// Asks whether to remove it.
    Remove,
}

impl AppAction {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            AppAction::Open => words::OPEN,
            AppAction::Update(_) => words::UPDATE,
            AppAction::Close => words::CLOSE,
            AppAction::ResetPermissions => words::RESET_PERMISSIONS,
            AppAction::Remove => words::ASK_TO_REMOVE,
        }
    }

    /// Whether the action is done to the app as a whole, rarely and not to be undone: it ends
    /// the app's page, where the others head it.
    pub(crate) fn ends_the_page(&self) -> bool {
        matches!(self, AppAction::ResetPermissions | AppAction::Remove)
    }

    /// Does the action to the app `id` through `library`.
    pub(crate) fn carry_out(&self, library: &Entity<Library>, id: &ProgramId, app: &mut App) {
        library.update(app, |library, cx| match self {
            AppAction::Open => library.open(id, cx),
            AppAction::Update(listed) => library.install_from(&listed.source, &listed.listed, cx),
            AppAction::Close => library.close(id, cx),
            AppAction::ResetPermissions => {
                let of = SettingsOf::Program(id.clone());
                for change in reset_permissions() {
                    library.change_settings(&of, change, cx);
                }
            }
            AppAction::Remove => library.ask_to_remove(id, cx),
        });
    }
}

/// The installed app `id` as its settings page says it; none once it is no longer installed.
fn app_info(library: &Library, id: &ProgramId) -> Option<AppInfo> {
    let program = library
        .installed()
        .iter()
        .find(|program| program.manifest.id() == id)?;
    let listed = library.listed_app(id);
    let source = listed.as_ref().and_then(|listed| {
        let read = library
            .sources()
            .iter()
            .find(|read| read.source == listed.source)?;
        Some(source_name(read))
    });
    let (operation, running) = (library.operation(id), library.is_running(id));
    let update = listed
        .filter(|listed| operation.is_none() && matches!(listed.offer, Offer::Update { .. }))
        .map(|listed| AppAction::Update(Box::new(listed)));
    let close = (running && library.closes_programs()).then_some(AppAction::Close);
    let reset = library
        .settings(&SettingsOf::Program(id.clone()))
        .is_ok_and(|shown| any_set_otherwise(&shown))
        .then_some(AppAction::ResetPermissions);
    let status = words::status(operation, library.start_stage(id))
        .or_else(|| running.then(|| words::RUNNING.to_owned()));
    Some(AppInfo {
        name: program.name(),
        icon: library.icon(id).cloned(),
        version: words::version_from(&program.manifest.version().to_string(), source.as_deref()),
        status,
        actions: [
            update,
            Some(AppAction::Open),
            close,
            reset,
            Some(AppAction::Remove),
        ]
        .into_iter()
        .flatten()
        .collect(),
    })
}

/// Each kind of permission with what its default holds, as the list of kinds shows them; none
/// where the settings cannot be read.
pub(crate) fn permission_defaults(library: &Library) -> Vec<(Permission, String)> {
    let Ok(shown) = library.settings(&SettingsOf::Global) else {
        return Vec::new();
    };
    Permission::ALL
        .iter()
        .map(|permission| (*permission, words::permission_value(*permission, &shown)))
        .collect()
}

/// The apps that set `permission` otherwise than its default, each with what it set, as the
/// kind's page lists them.
fn set_otherwise(library: &Library, permission: Permission) -> Vec<(ListedApp, String)> {
    listed_apps(library)
        .into_iter()
        .filter_map(|listed| {
            let shown = library
                .settings(&SettingsOf::Program(listed.id.clone()))
                .ok()?;
            permission.set_its_own(&shown).then(|| {
                let value = words::permission_value(permission, &shown);
                (listed, value)
            })
        })
        .collect()
}

/// Each kind of permission as an app's page lists it: what the app holds, said with
/// "(default)" while it follows the default, as a browser says a site's permission.
pub(crate) fn app_permissions(shown: &ShownSettings) -> Vec<(Permission, String)> {
    Permission::ALL
        .iter()
        .map(|permission| {
            let value = words::permission_value(*permission, shown);
            let said = if permission.set_its_own(shown) {
                value
            } else {
                words::defaulted(&value)
            };
            (*permission, said)
        })
        .collect()
}

/// What is the app's alone, as its page lists it under its permissions, each with what it
/// holds in a word: its machines, its file pickers and its sound output always, its links and
/// roles where it was given any.
pub(crate) fn app_details(shown: &ShownSettings) -> Vec<(AppDetail, String)> {
    let set = &shown.answer_with;
    let simulated = FileDialog::ALL
        .iter()
        .any(|dialog| set.paths.file_dialog(*dialog).is_some());
    let pickers = if simulated {
        words::SIMULATED
    } else {
        words::ASK
    };
    let output = set
        .audio_output
        .as_ref()
        .map_or(words::ASK.to_owned(), |output| output.label.clone());
    let mut details = vec![
        (
            AppDetail::Machines,
            words::how_many(shown.machines.len(), "machine", "machines"),
        ),
        (AppDetail::FilePickers, pickers.to_owned()),
        (AppDetail::SoundOutput, output),
    ];
    if !shown.link_schemes.is_empty() {
        let links = words::how_many(shown.link_schemes.len(), "kind of link", "kinds of link");
        details.push((AppDetail::Links, links));
    }
    if !shown.roles.is_empty() {
        let roles = words::how_many(shown.roles.len(), "role", "roles");
        details.push((AppDetail::Roles, roles));
    }
    details
}

/// Whether any kind of permission of the app whose settings are `shown` is set otherwise than
/// its default, so the app's page offers to reset them.
pub(crate) fn any_set_otherwise(shown: &ShownSettings) -> bool {
    Permission::ALL
        .iter()
        .any(|permission| permission.set_its_own(shown))
}

/// The changes that put every kind of permission of an app back on its default.
pub(crate) fn reset_permissions() -> Vec<SettingChange> {
    Permission::ALL
        .iter()
        .flat_map(|permission| permission.covers())
        .map(|which| SettingChange::FollowGlobal(*which))
        .collect()
}

/// Whether WaOS has settings of its own to show here: where apps open, where WaOS stays, the
/// phone's files, whether apps run interpreted, or developer access, each only where this system
/// offers the choice.
fn waos_has_settings(library: &Library, app: &App) -> bool {
    library.chosen_container(app).is_some()
        || library.kept_in_dock(app).is_some()
        || library.phone_files_reachable(app).is_some()
        || library.runs_interpreted_on(app).is_some()
        || library.signing_certificate(app).is_some()
        || developer_access_offered(library, app)
}

#[cfg(desktop)]
fn developer_access_offered(library: &Library, app: &App) -> bool {
    library.developer_access_on(app).is_some()
}

#[cfg(mobile)]
fn developer_access_offered(_library: &Library, _app: &App) -> bool {
    false
}

/// What developer access says: what it does, then whether WaOS listens, as `listening` says.
#[cfg(desktop)]
fn developer_access_said(listening: Option<Listening>) -> String {
    match listening {
        Some(Listening::On { port }) => {
            words::developer_access_listening(port, &network_addresses())
        }
        Some(Listening::Failed(why)) => words::developer_access_failed(&why),
        Some(Listening::Not) | None => words::DEVELOPER_ACCESS_DETAIL.to_owned(),
    }
}

/// What a setting says of itself: `detail`, then what it says of the `default`, whichever are
/// said.
pub(crate) fn said_with(detail: Option<&str>, default: Option<&str>) -> Option<String> {
    match (detail, default) {
        (Some(detail), Some(default)) => Some(format!("{detail} {default}")),
        (Some(said), None) | (None, Some(said)) => Some(said.to_owned()),
        (None, None) => None,
    }
}

/// While the answer to `question` is simulated, what the device of WaOS's own is; for the
/// camera, where this system has none, that it does not.
pub(crate) fn simulated_detail(question: Question) -> Option<&'static str> {
    match question {
        Question::Camera if !SIMULATED_CAMERA => Some(words::NO_SIMULATED_CAMERA),
        Question::Camera => Some(words::SIMULATED_CAMERA_DETAIL),
        Question::Microphone => Some(words::SIMULATED_MICROPHONE_DETAIL),
        Question::Notifications => None,
    }
}
