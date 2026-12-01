//! The library: the programs installed, each with its icon, to open and remove, and which of them
//! run; the sources added, each with what it lists, to install or update; the packages opened with
//! WaOS or picked in the system's file picker (`package_picker`), each waiting for the user to say
//! whether to install it, a package handed without a path first copied into a file of WaOS's own
//! (`logic::package_copies`); and the settings, global and each program's, with the page the
//! library is on (`settings`), and what the user searches the installed programs for. Every layout
//! of the library shows this one state. A click on a program's notification reaches the program
//! through it, as a program opened from it does. A program opened from it is opened by WaOS, as
//! every launcher opens one, and shows where the shell puts its views (`logic::window_manager`);
//! a program running is told it is opened again, and its windows come forward, or its tab. On
//! Android the user chooses between tasks and tabs (`launch_container`), which holds for programs
//! opened after, and the installed programs have shortcuts on the home screen and on WaOS's icon's menu
//! (`shortcuts`), and the global settings say whether WaOS may reach the phone's files
//! (`phone_files`).
//!
//! What reads the network or the disk at length, a source's index, a download, a program's load,
//! runs on the library's own tokio runtime, and its answer comes back to the main thread, where
//! the library changes and notifies. A program is installed, updated and removed by the package
//! manager (`waos::packages`), as Android's launcher asks its package manager: an install
//! is done once its code is compiled, and a program removed or updated while it runs ends first,
//! its tab closing and its windows with it, as a system ends an app it uninstalls or updates, and
//! opened by WaOS. What the package manager is doing to an app,
//! whoever asked (an install in flight, its session begun at the tap, downloading or installing,
//! or a removal), and a start optimizing it, compiling its code again, are shown on its tile and
//! its page, read from the package manager and WaOS alone. What was asked last and failed is the library's problem,
//! until the next thing asked succeeds or the user dismisses it.
//!
//! The invariant: the library changes what is installed only through the package manager, and
//! reads what is installed again after every change, with each program's icon, so what it shows
//! is what is installed; a source's listing is read against the installed programs whenever either
//! changes; which apps run, and the opens under way, are WaOS's own, and what is being
//! done to which app the package manager's, each as it last changed.

#[cfg(desktop)]
mod developer_access;
mod launch_container;
mod package_picker;
mod phone_files;
mod settings;
mod shortcuts;
#[cfg(test)]
pub(crate) mod test_server;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context as _, Result};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use tokio::runtime::Runtime;
use tokio::sync::watch;
use waft::ui::{self, NotificationActivation, PickedFile};
use waft::{App, Context, Entity, EventEmitter, OpenRequestedCallback, WeakEntity};
use waft_single_instance::{LaterLaunches, Launch};
use waos::packages::{InstallProgress, InstallSessionInfo, InstalledProgram};
use waos::sources::{Source, Url};
use waos::{
    OpenConfiguration, OpenError, OpenStage, Opened, OpenedFor, Opening, RunningInstances,
    ShutDown, WaOSHandle, WaOSPackages,
};
use waos_engine::OpenRequest;
use waos_engine::bindings::wasdk::platform::notifications::Activation;
use waos_package::{Category, ListedProgram, ProgramId};

use crate::logic::app_store::{
    AppStorePlace, CatalogApp, ListedSource, catalog, featured, updates,
};
use crate::logic::certificate_link;
use crate::logic::command_line::{Command, command};
#[cfg(desktop)]
use crate::logic::developer_access::DeveloperAccess;
use crate::logic::native_code::{
    BeforeOpening, CertificateShown, before_opening, needs_certificate,
};
use crate::logic::notification_permissions::NotificationPermissions;
use crate::logic::offers::{Offer, offer_of};
use crate::logic::often_used::{most_started, starts_lately};
use crate::logic::opened_package::OpenedPackage;
use crate::logic::opening;
use crate::logic::package_copies::{PackageCopies, document_name};
use crate::logic::preferences::{KeptPreferences, Preferences, PreferencesFile};
use crate::logic::program_faces::program_face;
use crate::logic::program_shortcuts::SystemShortcuts;
use crate::logic::setting_changes::Offered;
use crate::logic::system_notifications::program_activation;
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy};
use crate::state::deck::tabs::Tabs;
use crate::state::native_code::NativeCode;
use crate::state::phone_files::PhoneFiles;
#[cfg(desktop)]
pub(crate) use developer_access::offer_developer_access;
pub(crate) use package_picker::picks_packages;
pub(crate) use phone_files::show_phone_files;
pub(crate) use settings::{
    AppDetail, DeniedBySystem, LeftSettings, LibraryPage, SettingsPage, SwitchAsked,
    follow_notification_permissions, open_settings_when_asked,
};
use shortcuts::ShortcutsMatching;
pub(crate) use shortcuts::keep_system_shortcuts;
use waos_program_window::ProgramFace;

/// What is being done to an app, as its tile and its page say it, in the words Android shows its
/// user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PackageOperation {
    /// Its package is being downloaded, or taken in: the bytes received so far, of the total its
    /// source said, where it said one.
    Downloading { received: u64, total: Option<u64> },
    /// Its package is in and checked, and its code is being compiled; it is installed once that
    /// is done.
    Installing,
    /// It is being removed.
    Removing,
}

impl PackageOperation {
    /// What an install at `progress` is doing to its app.
    pub(crate) fn of(progress: InstallProgress) -> PackageOperation {
        match progress {
            InstallProgress::Receiving { received, total } => {
                PackageOperation::Downloading { received, total }
            }
            InstallProgress::Installing => PackageOperation::Installing,
        }
    }
}

pub(crate) struct Library {
    /// What is installed, what runs, the sources and what the user lets each app use.
    waos: WaOSHandle,
    /// Where each app's views go, the shell's, which the library's settings tell what the user
    /// chose.
    policy: PlacementPolicy,
    /// The deck's tabs, whose closing stops a program, on a phone; none on a desktop, where a
    /// program closes its own windows.
    tabs: Option<Entity<Tabs>>,
    /// WaOS's own preferences, where it keeps them.
    preferences: Option<KeptPreferences>,
    /// Where the store reads sources and installs from them, and programs load: reqwest needs
    /// tokio.
    work: Arc<Runtime>,
    /// How apps' native code runs here, which an open consults first.
    native_code: Entity<NativeCode>,
    /// Whether this install interprets apps' code.
    interprets: bool,
    installed: Vec<InstalledProgram>,
    /// The store's count of changes to what is installed that `installed` was read at, so a
    /// change the library made itself is not read twice.
    installed_at: u64,
    /// Each installed program's icon, a PNG, kept so a widget showing it shows the same bytes each
    /// build; none for one whose icon cannot be read.
    icons: HashMap<ProgramId, Arc<[u8]>>,
    /// The programs running now, by id, whoever started them.
    running: BTreeSet<ProgramId>,
    listings: Vec<SourceListing>,
    /// The installs in flight, the package manager's sessions.
    sessions: watch::Receiver<Vec<InstallSessionInfo>>,
    /// The apps being removed, as the package manager tells them.
    removing: watch::Receiver<BTreeSet<ProgramId>>,
    /// How many of the library's works are under way, for a test to wait until each answered.
    #[cfg(test)]
    works: usize,
    /// The opens under way, with their stage.
    opening: watch::Receiver<Opening>,
    /// What the user is asked now, and then the packages opened with WaOS waiting their turn.
    questions: Vec<Question>,
    /// Why what was asked last failed.
    problem: Option<String>,
    /// Where the packages handed without a path are copied while they are asked about.
    package_copies: PackageCopies,
    /// Whether the system's file picker the library opened for a package is open, until it
    /// answers (`package_picker`).
    picking: bool,
    /// The page the library is on.
    page: LibraryPage,
    /// The switch a program asked its user to change, on the settings page open for it.
    switch_asked: Option<SwitchAsked>,
    /// What the programs' pickers offer, read as a program's settings page is shown, so a build
    /// of the page asks no device.
    offered: Offered,
    /// The programs waiting for the user to leave the settings page the library is on.
    waiting_to_leave: Vec<LeftSettings>,
    /// What the system said of each program's notifications, where a program's app of its own
    /// says it; none where no app does.
    notification_permissions: Option<NotificationPermissions>,
    /// What the user searches the installed programs for, as typed; empty for nothing.
    search: String,
    /// The category whose apps alone the home shows; none for every app.
    category: Option<Category>,
    /// The installed apps their user starts most lately, the most started first, as last read.
    often_used: Vec<ProgramId>,
    /// The sources' pictures read so far, icons and screenshots, each by its address.
    pictures: HashMap<Url, Arc<[u8]>>,
    /// The app store's place the library is on.
    app_store_place: AppStorePlace,
    /// What the user searches the app store's apps for, as typed; empty for nothing.
    app_store_search: String,
    /// The category whose apps alone the app store shows; none for every app.
    app_store_category: Option<Category>,
    /// The source whose apps alone the app store shows; none for every source's.
    app_store_source: Option<Source>,
    /// Where the installed programs' shortcuts are kept, on Android; none elsewhere.
    shortcuts: Option<Rc<dyn SystemShortcuts>>,
    /// Whether they are being made to match what is installed.
    shortcuts_matching: ShortcutsMatching,
    /// Whether WaOS may reach the phone's files, where it reaches them only as the user allows.
    phone_files: Option<Entity<PhoneFiles>>,
    /// Whether computers on the network may reach WaOS's dev server, where WaOS offers it.
    #[cfg(desktop)]
    developer_access: Option<DeveloperAccess>,
}

/// A source the user added, and what it lists.
pub(crate) struct SourceListing {
    pub(crate) source: Source,
    pub(crate) listing: Listing,
    /// What the source calls itself, where its index says; none before it is read.
    pub(crate) name: Option<String>,
    /// The icon the source lists as its own, where its index says; none before it is read.
    pub(crate) icon: Option<String>,
    /// The apps the source puts forward, by their ids, the first the most.
    pub(crate) featured: Vec<ProgramId>,
}

impl SourceListing {
    /// The picture that stands for the source, as the source's pictures are named: the icon it
    /// lists, or its site's own where it lists none.
    pub(crate) fn logo(&self) -> String {
        self.icon
            .clone()
            .unwrap_or_else(|| self.source.site_picture())
    }
}

/// What a source lists, as far as it has been read.
pub(crate) enum Listing {
    Reading,
    /// Each program it lists, with what the library offers to do with it.
    Read(Vec<(ListedProgram, Offer)>),
    /// Why it could not be read.
    Failed(String),
}

/// What the library asks the user.
pub(crate) enum Question {
    /// Whether to install a package opened with WaOS.
    Install(Box<OpenedPackage>),
    /// Whether to remove an installed program, which `name` names to the user.
    Remove { id: ProgramId, name: String },
    /// Whether to run apps interpreted, many times slower, as the user opens the app `id`, which
    /// `name` names, where this install cannot sign apps' native code.
    RunInterpreted { id: ProgramId, name: String },
}

/// The library has something to ask or to say, and wants to be seen.
pub(crate) struct WantsToBeSeen;

/// The program `id` was opened from the library, or by a launch of WaOS, and its windows come
/// forward, taking the focus with the launch's activation token where it brought one.
pub(crate) struct ProgramOpened {
    pub(crate) id: ProgramId,
    pub(crate) activation_token: Option<String>,
}

impl EventEmitter<WantsToBeSeen> for Library {}

/// WaOS answered the open of the program `id` the user asked for: it runs, or `answer`'s error
/// says why not; for the shell, which shows it where it showed the open.
pub(crate) struct OpenAnswered {
    pub(crate) id: ProgramId,
    pub(crate) answer: Result<(), Arc<anyhow::Error>>,
}

impl EventEmitter<OpenAnswered> for Library {}

/// The user changed WaOS's own preferences, which hold from now on.
pub(crate) struct PreferencesChosen;

impl EventEmitter<PreferencesChosen> for Library {}

impl EventEmitter<ProgramOpened> for Library {}

/// How many threads the library's runtime reads, downloads and loads on.
const WORK_THREADS: usize = 2;

/// The source WaOS comes with, which its user removes as any other: the official source, the
/// catalog of apps their own repositories release.
const OFFICIAL_SOURCE: &str = "list.waos.app";

/// The sources the library starts with on a store whose list of sources was never made, as at
/// WaOS's first start: the official source.
pub(crate) fn first_sources() -> Vec<Source> {
    vec![
        OFFICIAL_SOURCE
            .parse()
            .expect("the official source is a website's address"),
    ]
}

/// The runtime the library reads sources, installs and loads apps on: reqwest needs tokio.
pub(crate) fn work() -> Result<Arc<Runtime>> {
    let work = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORK_THREADS)
        .thread_name("waos-library")
        .enable_all()
        .build()
        .context("the library's runtime")?;
    Ok(Arc::new(work))
}

/// The library over `waos`, telling `policy`, the shell's, the container the user chooses,
/// copying the packages handed without a path into `package_copies`, with WaOS's own preferences in `preferences`, where it
/// keeps them, on `work`, made by [`work`], opening apps as `native_code` says they run; none where
/// WaOS has shut down already.
pub(crate) fn open_library(
    app: &mut App,
    waos: WaOSHandle,
    package_copies: PackageCopies,
    policy: PlacementPolicy,
    preferences: Option<PreferencesFile>,
    work: Arc<Runtime>,
    native_code: Entity<NativeCode>,
) -> Result<Entity<Library>, ShutDown> {
    let interprets = native_code.read(app).interprets();
    let config = LibraryConfig {
        package_copies,
        policy,
        preferences: preferences.map(KeptPreferences::of),
        work,
        native_code,
        interprets,
    };
    let packages = waos.packages()?;
    let apps = waos.apps()?;
    let (running, opening) = (apps.running(), apps.opening());
    let made =
        |cx: &mut Context<Library>| Library::new(waos, &packages, running, opening, config, cx);
    Ok(app.new_entity(made))
}

/// How the library opens: where it copies packages, the shell's placement policy, WaOS's own preferences and
/// where it works.
struct LibraryConfig {
    package_copies: PackageCopies,
    policy: PlacementPolicy,
    preferences: Option<KeptPreferences>,
    work: Arc<Runtime>,
    native_code: Entity<NativeCode>,
    interprets: bool,
}

impl Library {
    /// The library over `waos`, opened as `config` says, following `packages`, the apps
    /// `running` and the opens under way (`opening`); what each source lists is read now. It
    /// holds only the handle of WaOS, so it keeps no WaOS that has shut down.
    fn new(
        waos: WaOSHandle,
        packages: &WaOSPackages,
        running: watch::Receiver<RunningInstances>,
        opening: watch::Receiver<Opening>,
        config: LibraryConfig,
        cx: &mut Context<Library>,
    ) -> Library {
        let LibraryConfig {
            package_copies,
            policy,
            preferences,
            work,
            native_code,
            interprets,
        } = config;
        let installed_at = *packages.changes().borrow();
        let installed = packages.installed();
        let sessions = packages.installing();
        let removing = packages.removing();
        let mut library = Library {
            icons: icons_of(packages, &installed),
            installed,
            installed_at,
            running: BTreeSet::new(),
            listings: Vec::new(),
            policy,
            waos,
            tabs: None,
            preferences,
            work,
            native_code,
            interprets,
            sessions,
            removing,
            #[cfg(test)]
            works: 0,
            opening: opening.clone(),
            questions: Vec::new(),
            problem: None,
            package_copies,
            picking: false,
            page: LibraryPage::Home,
            switch_asked: None,
            offered: Offered::default(),
            waiting_to_leave: Vec::new(),
            notification_permissions: None,
            search: String::new(),
            category: None,
            often_used: Vec::new(),
            pictures: HashMap::new(),
            app_store_place: AppStorePlace::default(),
            app_store_search: String::new(),
            app_store_category: None,
            app_store_source: None,
            shortcuts: None,
            shortcuts_matching: ShortcutsMatching::Idle,
            phone_files: None,
            #[cfg(desktop)]
            developer_access: None,
        };
        library.read_sources(cx);
        library.follow_running(running, cx);
        library.follow_sessions(packages, cx);
        library.follow_opens(opening, cx);
        library.follow_installed(packages, cx);
        library.often_used = library.most_started_lately();
        library
    }

    /// Reads again what is installed each time another part of WaOS changes it, as the dev server
    /// installs what `waos install` sends, from now on.
    fn follow_installed(&mut self, packages: &WaOSPackages, cx: &mut Context<Library>) {
        follow(
            packages.changes(),
            |library, changes, cx| library.read_installed_at(changes, cx),
            cx,
        );
    }

    /// Reads again what is installed where the package manager's count of changes, `changes`, is
    /// past the one the library read at: a change the library made itself it has read already.
    pub(super) fn read_installed_at(&mut self, changes: u64, cx: &mut Context<Library>) {
        if changes != self.installed_at {
            self.installed_changed(cx);
        }
    }

    /// Keeps which programs run as the runs' list changes, from now on.
    fn follow_running(
        &mut self,
        mut instances: watch::Receiver<RunningInstances>,
        cx: &mut Context<Library>,
    ) {
        self.running = instances.borrow_and_update().keys().cloned().collect();
        follow(
            instances,
            |library, running, cx| {
                library.running = running.into_keys().collect();
                cx.notify();
            },
            cx,
        );
    }

    /// Shows the installs in flight and the removals under way each time they change, from now
    /// on; they are read from the package manager as the library is shown.
    fn follow_sessions(&mut self, packages: &WaOSPackages, cx: &mut Context<Library>) {
        let sessions = packages.installing();
        follow(sessions, |_library, _sessions, cx| cx.notify(), cx);
        let removing = packages.removing();
        follow(removing, |_library, _removing, cx| cx.notify(), cx);
    }

    /// Shows the opens under way and their stage each time they change, from now on; they are
    /// read from the app instances as the library is shown.
    fn follow_opens(&mut self, opening: watch::Receiver<Opening>, cx: &mut Context<Library>) {
        follow(opening, |_library, _opening, cx| cx.notify(), cx);
    }

    /// From now on a program opened from the library may open in a tab of `tabs`, as on a phone,
    /// where programs open in tabs.
    pub(crate) fn open_in(&mut self, tabs: Entity<Tabs>) {
        self.tabs = Some(tabs);
    }

    /// The programs installed, by id.
    pub(crate) fn installed(&self) -> &[InstalledProgram] {
        &self.installed
    }

    /// The icon of the installed program `id`, a PNG; none where it cannot be read.
    pub(crate) fn icon(&self, id: &ProgramId) -> Option<&Arc<[u8]>> {
        self.icons.get(id)
    }

    /// The category whose apps alone the home shows; none for every app.
    pub(crate) fn category(&self) -> Option<Category> {
        self.category
    }

    /// The home shows the apps of `category` alone from now on; every app for `None`.
    pub(crate) fn show_category(&mut self, category: Option<Category>, cx: &mut Context<Library>) {
        if self.category != category {
            self.category = category;
            cx.notify();
        }
    }

    /// The categories the installed apps are filed under, each once, in the order of their
    /// spellings: the ones the home offers to show alone.
    pub(crate) fn categories(&self) -> Vec<Category> {
        let filed: BTreeSet<Category> = self
            .installed
            .iter()
            .filter_map(|app| app.manifest.category())
            .collect();
        filed.into_iter().collect()
    }

    /// The app store's place the library is on.
    pub(crate) fn app_store_place(&self) -> AppStorePlace {
        self.app_store_place
    }

    /// The app store shows `place` from now on.
    pub(crate) fn show_app_store_place(&mut self, place: AppStorePlace, cx: &mut Context<Library>) {
        if self.app_store_place != place {
            self.app_store_place = place;
            cx.notify();
        }
    }

    /// What the user searches the app store's apps for, as typed; empty for nothing.
    pub(crate) fn app_store_search(&self) -> &str {
        &self.app_store_search
    }

    /// The user searches the app store's apps for `typed` from now on.
    pub(crate) fn search_app_store_for(&mut self, typed: &str, cx: &mut Context<Library>) {
        if self.app_store_search != typed {
            typed.clone_into(&mut self.app_store_search);
            cx.notify();
        }
    }

    /// The category whose apps alone the app store shows; none for every app.
    pub(crate) fn app_store_category(&self) -> Option<Category> {
        self.app_store_category
    }

    /// The app store shows the apps of `category` alone from now on; every app for `None`.
    pub(crate) fn show_app_store_category(
        &mut self,
        category: Option<Category>,
        cx: &mut Context<Library>,
    ) {
        if self.app_store_category != category {
            self.app_store_category = category;
            cx.notify();
        }
    }

    /// The source whose apps alone the app store shows; none for every source's.
    pub(crate) fn app_store_source(&self) -> Option<&SourceListing> {
        let shown = self.app_store_source.as_ref()?;
        self.listings.iter().find(|read| &read.source == shown)
    }

    /// The app store shows the apps of `source` alone from now on, on its first place; every
    /// source's for `None`.
    pub(crate) fn show_app_store_source(
        &mut self,
        source: Option<Source>,
        cx: &mut Context<Library>,
    ) {
        if self.app_store_source != source {
            self.app_store_source = source;
            self.app_store_place = AppStorePlace::Discover;
            cx.notify();
        }
    }

    /// Takes back what last narrowed the app store's apps, the category before the source, as
    /// Backspace takes back the last token of its search; says whether anything narrowed them.
    pub(crate) fn widen_app_store(&mut self, cx: &mut Context<Library>) -> bool {
        if self.app_store_category.is_some() {
            self.show_app_store_category(None, cx);
            true
        } else if self.app_store_source.is_some() {
            self.show_app_store_source(None, cx);
            true
        } else {
            false
        }
    }

    /// The app store is as it opens: on its first place, with nothing searched and no category
    /// chosen. Whoever puts the library away asks, so the store comes back as it opens.
    pub(crate) fn reset_app_store(&mut self, cx: &mut Context<Library>) {
        self.show_app_store_source(None, cx);
        self.show_app_store_place(AppStorePlace::default(), cx);
        self.search_app_store_for("", cx);
        self.show_app_store_category(None, cx);
    }

    /// Every app the sources read so far list, each once, as the app store shows it: the one
    /// source's alone, while the store shows one.
    pub(crate) fn catalog(&self) -> Vec<CatalogApp> {
        catalog(&self.listed_sources())
    }

    /// The apps the sources put forward, as the app store shows them first.
    pub(crate) fn featured(&self) -> Vec<CatalogApp> {
        let sources = self.listed_sources();
        featured(&sources, &catalog(&sources))
    }

    /// The installed apps any source lists a newer version of, whichever source the store shows.
    pub(crate) fn updates(&self) -> Vec<CatalogApp> {
        updates(&catalog(&self.every_listed_source()))
    }

    /// The app `id` as its page in the app store shows it, whichever source the store shows
    /// alone: none where no source read lists it.
    pub(crate) fn listed_app(&self, id: &ProgramId) -> Option<CatalogApp> {
        catalog(&self.every_listed_source())
            .into_iter()
            .find(|app| app.listed.id == *id)
    }

    /// Reads the screenshots the app `id`'s source lists, for its page to show.
    fn read_screenshots_of(&mut self, id: &ProgramId, cx: &mut Context<Library>) {
        let Some(app) = self.listed_app(id) else {
            return;
        };
        for screenshot in app.listed.screenshots {
            self.read_picture(&app.source, screenshot, cx);
        }
    }

    /// The sources read so far that the store shows, as the catalog is made of them.
    fn listed_sources(&self) -> Vec<ListedSource<'_>> {
        let shown = self.app_store_source.as_ref();
        self.every_listed_source()
            .into_iter()
            .filter(|listed| shown.is_none_or(|shown| listed.source == shown))
            .collect()
    }

    /// The sources read so far, in the order they were added.
    fn every_listed_source(&self) -> Vec<ListedSource<'_>> {
        self.listings
            .iter()
            .filter_map(|read| match &read.listing {
                Listing::Read(apps) => Some(ListedSource {
                    source: &read.source,
                    featured: &read.featured,
                    apps,
                }),
                Listing::Reading | Listing::Failed(_) => None,
            })
            .collect()
    }

    /// Updates every installed app a source lists a newer version of.
    pub(crate) fn update_all(&mut self, cx: &mut Context<Library>) {
        for app in self.updates() {
            self.install_from(&app.source, &app.listed, cx);
        }
    }

    /// The installed apps their user starts most lately, the most started first, as read when
    /// the home last came into sight: none never started in the days the engine keeps.
    pub(crate) fn often_used(&self) -> &[ProgramId] {
        &self.often_used
    }

    /// Reads again which apps are started most lately. Whoever shows the home asks as it comes
    /// into sight, and not while it shows, where an app changing place under the pointer would be
    /// opened by mistake.
    pub(crate) fn read_often_used(&mut self, cx: &mut Context<Library>) {
        let often_used = self.most_started_lately();
        if often_used != self.often_used {
            self.often_used = often_used;
            cx.notify();
        }
    }

    /// The installed apps started in the days the engine keeps, the most started lately first.
    fn most_started_lately(&self) -> Vec<ProgramId> {
        let now = SystemTime::now();
        let started_lately: Vec<(ProgramId, u32)> = self
            .installed
            .iter()
            .map(|app| {
                let id = app.manifest.id();
                let days = (self.waos.activity().ok())
                    .map(|activity| activity.days_of(id))
                    .unwrap_or_default();
                (id.clone(), starts_lately(&days, now))
            })
            .collect();
        most_started(&started_lately)
    }

    /// What the user searches the installed programs for, as typed; empty for nothing.
    pub(crate) fn search(&self) -> &str {
        &self.search
    }

    /// The user searches the installed programs for `typed` from now on.
    pub(crate) fn search_for(&mut self, typed: &str, cx: &mut Context<Library>) {
        if self.search != typed {
            typed.clone_into(&mut self.search);
            cx.notify();
        }
    }

    /// Whether the program `id` runs now.
    pub(crate) fn is_running(&self, id: &ProgramId) -> bool {
        self.running.contains(id)
    }

    /// What the package manager is doing to the program `id` now, whoever asked: removing it, or
    /// an install of it in flight, receiving its package or installing it; none while nothing is.
    pub(crate) fn operation(&self, id: &ProgramId) -> Option<PackageOperation> {
        if self.removing.borrow().contains(id) {
            return Some(PackageOperation::Removing);
        }
        let sessions = self.sessions.borrow();
        let session = sessions.iter().find(|session| session.app == *id)?;
        Some(PackageOperation::of(session.progress))
    }

    /// The installs under way of apps not installed yet, one for each app, whoever asked: each
    /// app's first install.
    pub(crate) fn first_installs(&self) -> Vec<InstallSessionInfo> {
        let mut first: Vec<InstallSessionInfo> = Vec::new();
        for session in self.sessions.borrow().iter() {
            let installed = self.installed_program(&session.app).is_some();
            if !installed && first.iter().all(|shown| shown.app != session.app) {
                first.push(session.clone());
            }
        }
        first
    }

    /// Whether nothing is being done to any program, and every work the library asked for has
    /// answered.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.sessions.borrow().is_empty() && self.removing.borrow().is_empty() && self.works == 0
    }

    /// Where a start of the app `id` under way is: optimizing its code or starting it; none while
    /// no start of it is under way.
    pub(crate) fn start_stage(&self, id: &ProgramId) -> Option<OpenStage> {
        self.opening.borrow().get(id).copied()
    }

    /// Whether the library closes the programs it opened: where they open in tabs; not where they
    /// open in windows, which are a program's own to close.
    pub(crate) fn closes_programs(&self) -> bool {
        self.tabs.is_some() && self.policy.container() == LaunchContainer::Tab
    }

    /// Closes the program `id`'s tab, which stops it without asking, as a phone's switcher ends an
    /// app; nothing on a desktop.
    pub(crate) fn close(&mut self, id: &ProgramId, cx: &mut Context<Library>) {
        if let Some(tabs) = self.tabs.clone() {
            tabs.update(cx, |tabs, cx| tabs.close_program(id, cx));
        }
    }

    /// Stops the program `id` where it stands, without asking it: what ends a program that does
    /// not answer a quit. Nothing where it does not run.
    pub(crate) fn force_quit(&self, id: &ProgramId) {
        let (waos, id) = (self.waos.clone(), id.clone());
        let stopping = async move {
            if let Ok(apps) = waos.apps() {
                apps.stop(&id).await;
            }
        };
        // The run is ended whether or not the task's handle is kept.
        drop(self.work.spawn(stopping));
    }

    /// The sources added, in the order added, with what each lists.
    pub(crate) fn sources(&self) -> &[SourceListing] {
        &self.listings
    }

    /// What the user is asked now.
    pub(crate) fn question(&self) -> Option<&Question> {
        self.questions.first()
    }

    pub(crate) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub(crate) fn dismiss_problem(&mut self, cx: &mut Context<Library>) {
        self.problem = None;
        cx.notify();
    }

    /// Opens the installed program `id` for the user, as every launcher does, through WaOS: it
    /// starts, or the one running is told it is opened again; its windows come forward, or its
    /// tab, and it goes first among the recent programs. Where it shows is the shell's. One that
    /// cannot be opened is the library's problem, and asks to be seen.
    pub(crate) fn open(&mut self, id: &ProgramId, cx: &mut Context<Library>) {
        self.open_for_launch(id, None, cx);
    }

    /// [`open`](Self::open), as a launch of WaOS asked, as a pin of the program does: its window
    /// takes the focus with the launch's `activation_token` where it brought one. A program not
    /// installed, as one whose pin outlived it, is the library's problem, and asks to be seen.
    pub(crate) fn open_for_launch(
        &mut self,
        id: &ProgramId,
        activation_token: Option<String>,
        cx: &mut Context<Library>,
    ) {
        tracing::info!(
            %id,
            activation_token = activation_token.is_some(),
            "the user opens the program"
        );
        let Some(installed) = self.installed_now(id) else {
            self.failed(
                format!("{id} is not installed, or its files cannot be read"),
                cx,
            );
            cx.emit(WantsToBeSeen);
            return;
        };
        let approved = self.runs_interpreted();
        match before_opening(self.native_code.read(cx).way(approved)) {
            BeforeOpening::Open => {}
            BeforeOpening::AskForCertificate => {
                self.native_code
                    .update(cx, |native_code, cx| native_code.certificate_needed(cx));
                return;
            }
            BeforeOpening::AskToRunInterpreted => {
                let name = installed.name();
                self.ask(Question::RunInterpreted {
                    id: id.clone(),
                    name,
                });
                cx.notify();
                cx.emit(WantsToBeSeen);
                return;
            }
        }
        self.opened(id, activation_token, cx);
        let opening = self.open_now(id, OpenConfiguration::new(OpenedFor::User));
        let id = id.clone();
        self.work_then(
            async move { opening.await.map(drop).map_err(anyhow::Error::from) },
            move |library, opened, cx| {
                let answer = opened.map_err(Arc::new);
                match &answer {
                    Err(error) if needs_certificate(error) => library.certificate_needed(cx),
                    _ => {
                        let said = answer
                            .as_ref()
                            .map_err(|error| anyhow::anyhow!("{error:#}"));
                        library.program_opened(said.copied(), cx);
                    }
                }
                cx.emit(OpenAnswered { id, answer });
            },
            cx,
        );
    }

    /// Opens the installed program `id` as `configuration` asks, once the future is awaited.
    pub(super) fn open_now(
        &self,
        id: &ProgramId,
        configuration: OpenConfiguration,
    ) -> impl Future<Output = Result<Opened, OpenError>> + Send + 'static {
        let (waos, id) = (self.waos.clone(), id.clone());
        async move { waos.apps()?.open(&id, configuration).await }
    }

    /// The program `id` as its windows show it: its name and its icon.
    pub(super) fn face_of(&self, id: &ProgramId) -> ProgramFace {
        let packages = self.waos.packages().ok();
        program_face(
            id.as_str(),
            |id| packages.as_ref()?.get(id),
            |id| packages.as_ref()?.icon(id),
        )
    }

    /// The program installed under `id` now, as WaOS has it; none where it is not, or WaOS has
    /// shut down.
    fn installed_now(&self, id: &ProgramId) -> Option<InstalledProgram> {
        self.waos.packages().ok()?.get(id)
    }

    /// Opens `request`'s files with the program `id`, as `waos open` asks when it starts WaOS:
    /// handed to the program once it runs (`logic::opening`), and the program opened first.
    pub(crate) fn open_with(
        &mut self,
        id: &ProgramId,
        request: OpenRequest,
        cx: &mut Context<Library>,
    ) {
        self.opened(id, None, cx);
        let (waos, id) = (self.waos.clone(), id.clone());
        self.work_then(
            async move { opening::open_with(&waos, &id, request).await },
            Library::program_opened,
            cx,
        );
    }

    /// Hands the click `activation` on a notification of the program `id`'s to the program, the
    /// one running or else the installed one, opened first, which hears it once it listens
    /// (`logic::opening`). A click for a program no longer installed is the library's problem,
    /// which tells the user so and asks to be seen.
    pub(crate) fn notification_activated(
        &mut self,
        id: &ProgramId,
        activation: Activation,
        cx: &mut Context<Library>,
    ) {
        self.opened(id, None, cx);
        let (waos, id) = (self.waos.clone(), id.clone());
        self.work_then(
            async move { opening::notification_activated(&waos, &id, activation).await },
            Library::program_opened,
            cx,
        );
    }

    /// The program `id` is opened by the user: its windows come forward, with `activation_token`
    /// where the launch brought one, and it goes first among the recent programs on WaOS's icon.
    fn opened(
        &mut self,
        id: &ProgramId,
        activation_token: Option<String>,
        cx: &mut Context<Library>,
    ) {
        cx.emit(ProgramOpened {
            id: id.clone(),
            activation_token,
        });
        self.add_recent(id, cx);
    }

    /// What opening a program came to: one that could not be opened is the library's problem,
    /// and asks to be seen.
    fn program_opened(&mut self, opened: Result<()>, cx: &mut Context<Library>) {
        match opened {
            Ok(()) => self.succeeded(cx),
            Err(error) => {
                self.failed(format!("{error:#}"), cx);
                cx.emit(WantsToBeSeen);
            }
        }
    }

    /// Asks whether to remove the installed program `id`.
    pub(crate) fn ask_to_remove(&mut self, id: &ProgramId, cx: &mut Context<Library>) {
        let Some(program) = self.installed_program(id) else {
            return;
        };
        let name = program.name();
        self.ask(Question::Remove {
            id: id.clone(),
            name,
        });
        cx.notify();
    }

    /// Adds the source `text` names, a GitHub repository or an index's URL, and reads what it
    /// lists; text that names no source is the library's problem.
    pub(crate) fn add_source(&mut self, text: &str, cx: &mut Context<Library>) {
        let source = match text.trim().parse::<Source>() {
            Ok(source) => source,
            Err(error) => return self.failed(format!("{error}"), cx),
        };
        let added = (self.waos.sources())
            .map_err(|error| error.to_string())
            .and_then(|sources| {
                sources
                    .add(source.clone())
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = added {
            return self.failed(error, cx);
        }
        self.succeeded(cx);
        self.read_sources(cx);
    }

    /// Removes `source`, and what it listed with it.
    pub(crate) fn remove_source(&mut self, source: &Source, cx: &mut Context<Library>) {
        let Ok(sources) = self.waos.sources() else {
            return;
        };
        match sources.remove(source) {
            Ok(()) => {
                self.listings.retain(|listing| &listing.source != source);
                if self.app_store_source.as_ref() == Some(source) {
                    self.app_store_source = None;
                }
                self.succeeded(cx);
            }
            Err(error) => self.failed(format!("{error}"), cx),
        }
    }

    /// Reads again what every source lists: the sources the store keeps, each from its index.
    pub(crate) fn read_sources(&mut self, cx: &mut Context<Library>) {
        let Ok(sources) = self.waos.sources() else {
            return;
        };
        let sources = sources.list();
        self.listings = sources
            .iter()
            .map(|source| SourceListing {
                source: source.clone(),
                listing: Listing::Reading,
                name: None,
                icon: None,
                featured: Vec::new(),
            })
            .collect();
        for source in sources {
            let (waos, read) = (self.waos.clone(), source.clone());
            self.work_then(
                async move {
                    match waos.sources() {
                        Ok(sources) => sources.read(&read).await.map_err(|error| error.to_string()),
                        Err(shut_down) => Err(shut_down.to_string()),
                    }
                },
                move |library, index, cx| {
                    let read = match index {
                        Ok(index) => SourceListing {
                            listing: Listing::Read(offers_of(index.programs, &library.installed)),
                            name: index.name,
                            icon: index.icon,
                            featured: index.featured,
                            source: source.clone(),
                        },
                        Err(error) => SourceListing {
                            listing: Listing::Failed(error),
                            name: None,
                            icon: None,
                            featured: Vec::new(),
                            source: source.clone(),
                        },
                    };
                    library.source_read(read, cx);
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Installs `program` as `source` lists it, a new program or an update of an installed one,
    /// unless the package manager is doing something to it already; a run of it ends before the
    /// update replaces it, its tab closing.
    pub(crate) fn install_from(
        &mut self,
        source: &Source,
        program: &ListedProgram,
        cx: &mut Context<Library>,
    ) {
        if self.operation(&program.id).is_some() {
            return;
        }
        let packages = match self.waos.packages() {
            Ok(packages) => packages,
            Err(shut_down) => return self.failed(shut_down.to_string(), cx),
        };
        let installed = packages.install_listed(source, program);
        let installing = async move { Ok(installed.await?) };
        self.install(&program.id, installing, None, cx);
    }

    /// Waits for the install of the program `id`, its session begun, as `installing` does, then
    /// removes `copy`, the package's copy where it was copied to be asked about: once it is
    /// installed, its tab closes where an update ended its run, and a new program is offered a
    /// place on the home screen.
    fn install(
        &mut self,
        id: &ProgramId,
        installing: impl Future<Output = Result<InstalledProgram>> + Send + 'static,
        copy: Option<PathBuf>,
        cx: &mut Context<Library>,
    ) {
        let first_install = self.installed_program(id).is_none();
        let id = id.clone();
        self.work_then(
            installing,
            move |library, installed, cx| {
                if let Some(copy) = &copy {
                    library.package_copies.remove(copy);
                }
                let succeeded = installed.is_ok();
                match installed {
                    Ok(_) => {
                        // The tab of the run the update ended, where it had one.
                        library.close(&id, cx);
                        library.succeeded(cx);
                    }
                    Err(error) if needs_certificate(&error) => library.certificate_needed(cx),
                    Err(error) => library.failed(format!("{error:#}"), cx),
                }
                library.installed_changed(cx);
                if succeeded && first_install {
                    library.offer_home_screen(&id, cx);
                }
            },
            cx,
        );
        cx.notify();
    }

    /// Takes the files the system opened with WaOS: each package waits for the user to say
    /// whether to install it, and the library asks to be seen; a file that cannot be installed is
    /// the library's problem.
    pub(crate) fn open_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Library>) {
        tracing::info!(?files, "the system opened files with WaOS");
        for file in files {
            match OpenedPackage::open(&file) {
                Ok(package) => self.ask(Question::Install(Box::new(package))),
                Err(error) => {
                    self.package_copies.remove(&file);
                    self.problem = Some(format!("{error:#}"));
                }
            }
        }
        cx.emit(WantsToBeSeen);
        cx.notify();
    }

    /// Takes `documents`, files the system opened with WaOS without a path, as Android hands a
    /// document from its Files app: each is read whole, copied into a file of WaOS's own
    /// (`logic::package_copies`), and then asked about as a file opened with a path is; one that
    /// cannot be read or kept is the library's problem, and the library asks to be seen.
    pub(crate) fn open_documents(&mut self, documents: Vec<PickedFile>, cx: &mut Context<Library>) {
        for document in documents {
            let name = document_name(&document).unwrap_or_default();
            tracing::info!(name, "the system opened a document with WaOS");
            let reading = match document {
                // A document with a path is a file opened with WaOS like any other.
                PickedFile::Path(path) => {
                    self.open_files(vec![path], cx);
                    continue;
                }
                PickedFile::Handle(handle) => handle.read_all(),
                PickedFile::Stream(stream) => stream.read_all(),
            };
            let library = cx.weak_entity();
            // The task runs to its end whether or not its handle is kept.
            let _reading = cx.spawn(async move |cx| {
                let read = reading
                    .await
                    .with_context(|| format!("{name} could not be read"));
                cx.update(|app: &mut App| {
                    if let Some(library) = library.upgrade() {
                        library.update(app, |library, cx| library.document_read(name, read, cx));
                    }
                });
            });
        }
    }

    /// What reading the document `name` came to: its bytes are copied, off the main thread, and
    /// the copy asked about; why not, otherwise.
    fn document_read(&mut self, name: String, read: Result<Vec<u8>>, cx: &mut Context<Library>) {
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(error) => return self.document_failed(&error, cx),
        };
        let copies = self.package_copies.clone();
        self.work_then(
            async move { copies.write(&name, &bytes) },
            |library, copied, cx| match copied {
                Ok(copy) => library.open_files(vec![copy], cx),
                Err(error) => library.document_failed(&error, cx),
            },
            cx,
        );
    }

    fn document_failed(&mut self, error: &anyhow::Error, cx: &mut Context<Library>) {
        self.failed(format!("{error:#}"), cx);
        cx.emit(WantsToBeSeen);
    }

    /// The user's answer to the question asked now: yes installs the package, or removes the
    /// program; no leaves it. A package copied for the question is removed either way, once it is
    /// installed where yes. The next question, if any, is asked then.
    pub(crate) fn answer(&mut self, yes: bool, cx: &mut Context<Library>) {
        if self.questions.is_empty() {
            return;
        }
        match (self.questions.remove(0), yes) {
            (Question::Install(package), true) => self.install_opened(package, cx),
            (Question::Install(package), false) => self.package_copies.remove(package.file()),
            (Question::Remove { id, .. }, true) => self.remove(&id, cx),
            (Question::Remove { .. }, false) => {}
            (Question::RunInterpreted { id, .. }, true) => {
                self.choose_preferences(|chosen| chosen.runs_interpreted = true, cx);
                self.open(&id, cx);
            }
            (Question::RunInterpreted { .. }, false) => {}
        }
        cx.notify();
    }

    /// Installs `package`, opened with WaOS, its copy removed once it is installed or refused.
    fn install_opened(&mut self, package: Box<OpenedPackage>, cx: &mut Context<Library>) {
        tracing::info!(file = %package.file().display(), "the user said to install");
        let id = package.manifest().id().clone();
        let copy = package.file().to_path_buf();
        let packages = match self.waos.packages() {
            Ok(packages) => packages,
            Err(shut_down) => return self.failed(shut_down.to_string(), cx),
        };
        let installed = packages.install_file(&id, &copy);
        let installing = async move { Ok(installed.await?) };
        self.install(&id, installing, Some(copy), cx);
    }

    /// Removes the installed program `id`: one that runs ends first, its tab closing and its
    /// windows with it, as a system ends an app it uninstalls.
    fn remove(&mut self, id: &ProgramId, cx: &mut Context<Library>) {
        self.close(id, cx);
        let packages = match self.waos.packages() {
            Ok(packages) => packages,
            Err(shut_down) => return self.failed(shut_down.to_string(), cx),
        };
        self.work_then(
            packages.remove(id),
            move |library, removed, cx| {
                match removed {
                    Ok(()) => library.succeeded(cx),
                    Err(error) => library.failed(format!("{error:#}"), cx),
                }
                library.installed_changed(cx);
            },
            cx,
        );
        cx.notify();
    }

    fn ask(&mut self, question: Question) {
        self.questions.push(question);
    }

    /// A source was read, as `read` says, unless it was removed meanwhile: its logo and its
    /// apps' icons are read after it, and once every source is read, the pictures none lists any
    /// more go.
    fn source_read(&mut self, read: SourceListing, cx: &mut Context<Library>) {
        let Some(kept) = self
            .listings
            .iter_mut()
            .find(|kept| kept.source == read.source)
        else {
            return;
        };
        *kept = read;
        let source = kept.source.clone();
        let icons: Vec<String> = match &kept.listing {
            Listing::Read(apps) => apps
                .iter()
                .filter_map(|(app, _)| app.icon.clone())
                .chain([kept.logo()])
                .collect(),
            Listing::Reading | Listing::Failed(_) => Vec::new(),
        };
        for icon in icons {
            self.read_picture(&source, icon, cx);
        }
        cx.notify();
    }

    /// The picture that stands for the source `read`, once it was read; none before, and none
    /// for a source that lists no icon on a site that has no picture of its own.
    pub(crate) fn source_logo(&self, read: &SourceListing) -> Option<&Arc<[u8]>> {
        self.picture(&read.source, &read.logo())
    }

    /// The picture `source` lists as `picture`, an icon or a screenshot, once it was read; none
    /// before, and none for one that could not be.
    pub(crate) fn picture(&self, source: &Source, picture: &str) -> Option<&Arc<[u8]>> {
        self.pictures.get(&source.picture_url(picture).ok()?)
    }

    /// Reads the picture `source` lists as `picture`, unless it was read already; whoever shows
    /// it is told once it is there.
    pub(crate) fn read_picture(
        &mut self,
        source: &Source,
        picture: String,
        cx: &mut Context<Library>,
    ) {
        let Ok(url) = source.picture_url(&picture) else {
            return;
        };
        if self.pictures.contains_key(&url) {
            return;
        }
        let (waos, from) = (self.waos.clone(), source.clone());
        self.work_then(
            async move {
                let sources = waos.sources().ok()?;
                Some(sources.picture(&from, &picture).await)
            },
            move |library, read, cx| match read {
                Some(Ok(bytes)) => {
                    library.pictures.insert(url, Arc::from(bytes));
                    cx.notify();
                }
                Some(Err(error)) => tracing::info!(%error, "a source's picture is not shown"),
                // WaOS has shut down: nothing is shown any more.
                None => {}
            },
            cx,
        );
    }

    /// The store changed what is installed: read it again, and what each listing offers.
    fn installed_changed(&mut self, cx: &mut Context<Library>) {
        let Ok(packages) = self.waos.packages() else {
            return;
        };
        self.installed_at = *packages.changes().borrow();
        self.installed = packages.installed();
        self.icons = icons_of(&packages, &self.installed);
        self.often_used = self.most_started_lately();
        if self
            .category
            .is_some_and(|shown| !self.categories().contains(&shown))
        {
            self.category = None;
        }
        for read in &mut self.listings {
            if let Listing::Read(offers) = &mut read.listing {
                let listed = offers.drain(..).map(|(program, _)| program).collect();
                *offers = offers_of(listed, &self.installed);
            }
        }
        self.leave_a_removed_apps_page(cx);
        cx.notify();
    }

    fn installed_program(&self, id: &ProgramId) -> Option<&InstalledProgram> {
        self.installed
            .iter()
            .find(|program| program.manifest.id() == id)
    }

    fn succeeded(&mut self, cx: &mut Context<Library>) {
        self.problem = None;
        cx.notify();
    }

    /// Whether WaOS is kept in the Dock or the taskbar; none where WaOS is no desktop's launcher,
    /// as where programs do not open in windows of their own, or keeps no preferences.
    pub(crate) fn kept_in_dock(&self) -> Option<bool> {
        if self.policy.system_container() != Some(LaunchContainer::Window) {
            return None;
        }
        let preferences = self.preferences.as_ref()?;
        Some(preferences.chosen().kept_in_dock)
    }

    /// WaOS is kept in the Dock or the taskbar from now on, or else has only an icon in the menu
    /// bar or the tray, as `kept` says, kept in WaOS's preferences; where it cannot be kept,
    /// nothing changes, and that is the library's problem.
    pub(crate) fn keep_in_dock(&mut self, kept: bool, cx: &mut Context<Library>) {
        if self.kept_in_dock().is_some() {
            self.choose_preferences(|chosen| chosen.kept_in_dock = kept, cx);
        }
    }

    /// Whether apps run interpreted where this install interprets them, as the user approved
    /// and may turn off again in WaOS's settings; none where it signs or the system runs them.
    pub(crate) fn runs_interpreted_on(&self) -> Option<bool> {
        self.interprets.then(|| self.runs_interpreted())
    }

    /// Apps run interpreted from now on, or not, as `on` says, kept in WaOS's preferences.
    pub(crate) fn run_interpreted(&mut self, on: bool, cx: &mut Context<Library>) {
        if self.interprets {
            self.choose_preferences(|chosen| chosen.runs_interpreted = on, cx);
        }
    }

    /// The certificate that signs apps' code, where this install signs it: none outside, and
    /// inside none while there is none.
    pub(crate) fn signing_certificate(&self, app: &App) -> Option<Option<CertificateShown>> {
        let native_code = self.native_code.read(app);
        native_code.certificate().map(|shown| shown.cloned())
    }

    /// Whether the user approved running apps interpreted.
    fn runs_interpreted(&self) -> bool {
        (self.preferences.as_ref()).is_some_and(|preferences| preferences.chosen().runs_interpreted)
    }

    /// An install or an open needed the user's certificate, which WaOS asks for.
    fn certificate_needed(&mut self, cx: &mut Context<Library>) {
        self.native_code
            .update(cx, |native_code, cx| native_code.certificate_needed(cx));
    }

    /// WaOS's own preferences as `change` makes them, once they are kept; where they cannot be,
    /// nothing changes, and that is the library's problem.
    fn choose_preferences(
        &mut self,
        change: impl FnOnce(&mut Preferences),
        cx: &mut Context<Library>,
    ) {
        let Some(preferences) = &mut self.preferences else {
            return;
        };
        match preferences.choose(change) {
            Ok(()) => {
                self.succeeded(cx);
                cx.emit(PreferencesChosen);
            }
            Err(error) => self.failed(format!("{error:#}"), cx),
        }
    }

    fn failed(&mut self, why: String, cx: &mut Context<Library>) {
        tracing::info!(%why, "the library could not do what was asked");
        self.problem = Some(why);
        cx.notify();
    }

    /// Runs `work` on the library's runtime, and hands what it answers to `then` on the main
    /// thread once it is done; a library gone by then hears nothing.
    fn work_then<T: Send + 'static>(
        &mut self,
        work: impl Future<Output = T> + Send + 'static,
        then: impl FnOnce(&mut Library, T, &mut Context<Library>) + 'static,
        cx: &mut Context<Library>,
    ) {
        let working = self.work.spawn(work);
        #[cfg(test)]
        {
            self.works += 1;
        }
        let library = cx.weak_entity();
        // The task runs to its end whether or not its handle is kept.
        let _done = cx.spawn(async move |cx| {
            let answer = working.await;
            cx.update(|app: &mut App| {
                let Some(library) = library.upgrade() else {
                    return;
                };
                library.update(app, |library, cx| {
                    #[cfg(test)]
                    {
                        library.works -= 1;
                    }
                    match answer {
                        Ok(answer) => then(library, answer, cx),
                        Err(error) => {
                            tracing::warn!(%error, "the library's work ended without an answer");
                        }
                    }
                });
            });
        });
    }
}

/// From now on, the files the system opens with WaOS go to `library`, and so does what each of
/// `later_launches` of WaOS asks, read by WaOS's command line; those opened before, as at launch,
/// go there now. WaOS opens no links of its own but a store's callback with a certificate, which
/// goes to `native_code`, and the system hands it every file by its path.
pub(crate) fn take_files_opened_with_waos(
    app: &mut App,
    library: &Entity<Library>,
    native_code: &Entity<NativeCode>,
    later_launches: Option<LaterLaunches>,
) {
    app.set_open_requested_handler(Some(opened_with_waos(library, native_code)));
    if let Some(later_launches) = later_launches {
        hear_later_launches(app, later_launches, library);
    }
}

/// What takes a request to open files with WaOS: `library`, which asks to be seen, and asks
/// whether to install each package; a launch with nothing to open only shows it. A store's
/// callback with a certificate goes to `native_code` before any link is logged, and alone leaves
/// the library as it is.
fn opened_with_waos(
    library: &Entity<Library>,
    native_code: &Entity<NativeCode>,
) -> OpenRequestedCallback {
    let (library, native_code) = (library.downgrade(), native_code.downgrade());
    Rc::new(move |app, request: ui::OpenRequest| {
        let Some(library) = library.upgrade() else {
            return;
        };
        let (certificates, links): (Vec<String>, Vec<String>) = (request.links.into_iter())
            .partition(|link| certificate_link::is_certificate_callback(link));
        let only_certificates =
            !certificates.is_empty() && links.is_empty() && request.files.is_empty();
        if let Some(native_code) = native_code.upgrade() {
            for certificate in certificates {
                native_code.update(app, |native_code, cx| native_code.take(&certificate, cx));
            }
        }
        if only_certificates {
            return;
        }
        if !links.is_empty() {
            tracing::info!(?links, "links opened with WaOS, which opens none");
        }
        let opened = OpenedFiles::of(request.files);
        library.update(app, |library, cx| {
            // A launch with nothing to open still shows the library, as open_files asks.
            if !opened.paths.is_empty() || opened.documents.is_empty() {
                library.open_files(opened.paths, cx);
            }
            library.open_documents(opened.documents, cx);
        });
    })
}

/// Does what each later launch of WaOS asks, for as long as WaOS runs, which holds its claim to be
/// the one instance meanwhile.
fn hear_later_launches(
    app: &mut App,
    mut later_launches: LaterLaunches,
    library: &Entity<Library>,
) {
    let library = library.downgrade();
    app.spawn(async move |cx| {
        loop {
            let launch = later_launches.next_launch().await;
            cx.update(|app| carry_out_launch(app, launch, &library));
        }
    });
}

/// Does what `launch` asks, read by WaOS's command line in the folder it was started in: its files
/// opened with WaOS, as the system's own requests are, or with the program it names in `library`,
/// or that program opened or brought forward with the launch's activation token; any other launch
/// shows WaOS, as a launch with nothing to open does.
fn carry_out_launch(app: &mut App, launch: Launch, library: &WeakEntity<Library>) {
    let asked = command(launch.arguments).map(|asked| asked.in_folder(&launch.current_dir));
    match asked {
        Ok(Command::OpenWithWaos(files)) => app.open_requested(request_to_open_with_waos(files)),
        Ok(Command::Open { id, files }) => {
            let request = OpenRequest {
                files,
                links: Vec::new(),
            };
            if let Some(library) = library.upgrade() {
                library.update(app, |library, cx| library.open_with(&id, request, cx));
            }
        }
        Ok(Command::ShowProgram { id }) => {
            if let Some(library) = library.upgrade() {
                let token = launch.activation_token;
                library.update(app, |library, cx| library.open_for_launch(&id, token, cx));
            }
        }
        Ok(Command::Show(_)) => app.open_requested(ui::OpenRequest::default()),
        Err(usage) => {
            tracing::warn!(usage, "a later launch of WaOS asked for nothing it takes");
            app.open_requested(ui::OpenRequest::default());
        }
    }
}

/// A request to open `files`, by their paths on the machine, with WaOS.
pub(crate) fn request_to_open_with_waos(files: Vec<PathBuf>) -> ui::OpenRequest {
    ui::OpenRequest {
        files: files.into_iter().map(PickedFile::Path).collect(),
        links: Vec::new(),
    }
}

/// The files the system hands WaOS, opened with it or picked: files by their paths on the
/// machine, as the desktop systems and iOS give them, and documents without one, as Android gives
/// a `content:` document.
struct OpenedFiles {
    paths: Vec<PathBuf>,
    documents: Vec<PickedFile>,
}

impl OpenedFiles {
    /// `files`, by whether the system gave each a path.
    fn of(files: Vec<PickedFile>) -> OpenedFiles {
        let (mut paths, mut documents) = (Vec::new(), Vec::new());
        for file in files {
            match file {
                PickedFile::Path(path) => paths.push(path),
                document @ (PickedFile::Handle(_) | PickedFile::Stream(_)) => {
                    documents.push(document);
                }
            }
        }
        OpenedFiles { paths, documents }
    }
}

/// From now on, a click on a program's notification goes to the program its id names, through
/// `library`: one on a notification WaOS posted as itself, the click that started WaOS among them,
/// waiting until now, and each arriving on `posted_as_programs`, those WaOS posted as the
/// programs themselves.
pub(crate) fn take_notification_clicks(
    app: &mut App,
    library: &Entity<Library>,
    posted_as_programs: Option<UnboundedReceiver<NotificationActivation>>,
) {
    let library = library.downgrade();
    let own = library.clone();
    app.set_notification_activated_handler(Some(Rc::new(move |app, activation| {
        hand_click_to_program(app, &own, activation);
    })));
    if let Some(mut clicks) = posted_as_programs {
        app.spawn(async move |cx| {
            while let Some(activation) = clicks.next().await {
                cx.update(|app| hand_click_to_program(app, &library, activation));
            }
        });
    }
}

/// Hands the click `activation` to the program its notification's id names, through `library`.
fn hand_click_to_program(
    app: &mut App,
    library: &WeakEntity<Library>,
    activation: NotificationActivation,
) {
    let Some((id, activation)) = program_activation(activation) else {
        tracing::info!("a click on a notification of no program's: left");
        return;
    };
    if let Some(library) = library.upgrade() {
        library.update(app, |library, cx| {
            library.notification_activated(&id, activation, cx)
        });
    }
}

/// Hands each change `changes` tells from now on to `changed`, on the main thread, for as long as
/// the library lives and `changes` has a sender.
pub(super) fn follow<T: Clone + Send + Sync + 'static>(
    mut changes: watch::Receiver<T>,
    changed: impl Fn(&mut Library, T, &mut Context<Library>) + 'static,
    cx: &mut Context<Library>,
) {
    // The task runs to its end, with the library or the sender, whether or not its handle is
    // kept.
    let library = cx.weak_entity();
    let _following = cx.spawn(async move |cx| {
        while changes.changed().await.is_ok() {
            let now = changes.borrow_and_update().clone();
            let Some(library) = library.upgrade() else {
                return;
            };
            cx.update(|app: &mut App| library.update(app, |library, cx| changed(library, now, cx)));
        }
    });
}

/// The icon of each of `installed`, as `packages` keeps it; one that cannot be read is left out,
/// as the package manager says.
fn icons_of(
    packages: &WaOSPackages,
    installed: &[InstalledProgram],
) -> HashMap<ProgramId, Arc<[u8]>> {
    installed
        .iter()
        .filter_map(|program| {
            let id = program.manifest.id();
            Some((id.clone(), packages.icon(id)?))
        })
        .collect()
}

/// Each of `listed` with what it offers against `installed`.
fn offers_of(
    listed: Vec<ListedProgram>,
    installed: &[InstalledProgram],
) -> Vec<(ListedProgram, Offer)> {
    listed
        .into_iter()
        .map(|program| {
            let offer = offer_of(&program, installed);
            (program, offer)
        })
        .collect()
}
