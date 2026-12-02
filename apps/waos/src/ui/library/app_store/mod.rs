//! The app store, a page of its own behind the home's plus, with a way back. What the layouts
//! share is here: what the store shows ([`StorePlaces`]), Discover's apps, those the sources put
//! forward and those a search or a category narrows them to ([`Discover`]), an app's own page
//! ([`AppPage`]), each source as its row shows it ([`SourceRow`]), each read from the library by
//! whoever reads it for the store; and what the store's controls do ([`StoreCallbacks`]). The
//! controls are each layout's.
//!
//! The invariant: an app's row offers exactly what the library offers for it (`logic::offers`),
//! and how far its install is while the library installs it, whatever the offer, until its code is
//! ready, as its icon on the home shows (`install_progress`).

pub(crate) mod cupertino;
pub(crate) mod cupertino_app_page;
pub(crate) mod fluent;
pub(crate) mod fluent_app_page;

#[cfg(test)]
mod tests;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{App, Listener, ValueChanged};
use waos::sources::Source;
use waos_package::{Category, ProgramId};

use super::install_progress::Progress;
use super::words;
use crate::logic::app_store::{AppStorePlace, CatalogApp, categories, looked_for};
use crate::logic::offers::Offer;
use crate::state::library::{Library, LibraryPage, Listing, SourceListing};

/// What the store shows: the place it is on, and what each of its three places shows.
#[derive(Clone, Debug, Default)]
pub(crate) struct StorePlaces {
    pub(crate) shown: AppStorePlace,
    pub(crate) discover: Discover,
    /// Whether any source lists an app: while none does, Discover says so, and else that none is
    /// what was asked for.
    pub(crate) lists_apps: bool,
    /// The apps with a newer version.
    pub(crate) updates: Vec<StoreApp>,
    pub(crate) sources: Vec<SourceRow>,
    /// What the user searches the apps for, as typed; empty for nothing.
    pub(crate) search: String,
    /// The category whose apps alone the store shows; none for every app.
    pub(crate) category: Option<Category>,
    /// The name of the source whose apps alone the store shows; none for every source's.
    pub(crate) source: Option<String>,
}

impl StorePlaces {
    /// What `library` has the store show.
    pub(crate) fn of(library: &Library) -> StorePlaces {
        StorePlaces {
            shown: library.app_store_place(),
            discover: discover(library),
            lists_apps: !library.catalog().is_empty(),
            updates: updates(library),
            sources: source_rows(library),
            search: library.app_store_search().to_owned(),
            category: library.app_store_category(),
            source: library.app_store_source().map(source_name),
        }
    }

    /// The names of what narrows the apps, each a token before the search: the source shown
    /// alone, then the category chosen.
    pub(crate) fn narrowed_to(&self) -> Vec<String> {
        let category = self
            .category
            .map(|category| words::category(category).to_owned());
        self.source.iter().cloned().chain(category).collect()
    }
}

/// What Add calls with the source typed, answering whether it was added, which empties the field,
/// as Flutter's `ConfirmDismissCallback` answers whether to go on.
pub(crate) type AddSourceCallback = Rc<dyn Fn(&mut App, String) -> bool>;

/// What the store's controls do. Each layout's controls call these.
#[derive(Clone)]
pub(crate) struct StoreCallbacks {
    /// Back, to the home.
    pub(crate) on_back: Listener,
    /// An app's row, to its page.
    pub(crate) on_show_page: ValueChanged<LibraryPage>,
    pub(crate) on_place: ValueChanged<AppStorePlace>,
    pub(crate) on_search: ValueChanged<String>,
    /// A category's chip, or its token taken back.
    pub(crate) on_category: ValueChanged<Option<Category>>,
    /// A source's Show apps, or its token taken back.
    pub(crate) on_source: ValueChanged<Option<Source>>,
    /// Backspace in the empty search, which takes back the last token.
    pub(crate) on_widen: Listener,
    /// Get or Update.
    pub(crate) on_install: ValueChanged<CatalogApp>,
    pub(crate) on_update_all: Listener,
    /// Add, with the source typed.
    pub(crate) on_add_source: AddSourceCallback,
    pub(crate) on_remove_source: ValueChanged<Source>,
    /// Install from file, which shows the system's file picker for a package; none where the
    /// system has no file picker, and the store offers no Install from file.
    pub(crate) on_install_from_file: Option<Listener>,
}

impl fmt::Debug for StoreCallbacks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreCallbacks")
            .field("install_from_file", &self.on_install_from_file.is_some())
            .finish_non_exhaustive()
    }
}

/// What a listed program's row offers, or says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowAction {
    Get,
    Update,
    /// Its install is under way, which its button shows in its place.
    Installing {
        progress: Progress,
        /// What is read aloud of it: Downloading… and how far, or Installing… (`words::status`).
        status: String,
    },
    Installed,
}

/// One app as the store shows it, in a row or a card: its icon, its name, a line under it, and
/// what can be done with it.
#[derive(Clone, Debug)]
pub(crate) struct StoreApp {
    pub(crate) app: CatalogApp,
    /// The icon its source lists, once read; else its own where it is installed; none for one
    /// neither has, which shows the default icon.
    pub(crate) icon: Option<Arc<[u8]>>,
    /// What its source says it is, in a line; its version where the source says none, and the
    /// version installed where it updates one.
    pub(crate) line: String,
    pub(crate) action: RowAction,
}

/// What the store's first place shows: the apps the sources put forward, the categories to
/// narrow by, and the apps listed, those the user looks for where they search or chose a
/// category.
#[derive(Clone, Debug, Default)]
pub(crate) struct Discover {
    /// None while the user searches or chose a category, where the place shows what was asked
    /// for alone.
    pub(crate) featured: Vec<StoreApp>,
    pub(crate) categories: Vec<Category>,
    pub(crate) apps: Vec<StoreApp>,
}

/// What `library`'s app store shows on its first place.
fn discover(library: &Library) -> Discover {
    let catalog = library.catalog();
    let (search, category) = (library.app_store_search(), library.app_store_category());
    let asked = !search.trim().is_empty() || category.is_some();
    let featured = if asked {
        Vec::new()
    } else {
        library.featured()
    };
    let shown = |apps: Vec<CatalogApp>| -> Vec<StoreApp> {
        apps.iter().map(|app| store_app(app, library)).collect()
    };
    Discover {
        featured: shown(featured),
        categories: categories(&catalog),
        apps: shown(looked_for(&catalog, search, category)),
    }
}

/// The apps `library`'s app store offers an update of.
fn updates(library: &Library) -> Vec<StoreApp> {
    library
        .updates()
        .iter()
        .map(|app| store_app(app, library))
        .collect()
}

fn store_app(app: &CatalogApp, library: &Library) -> StoreApp {
    let listed = &app.listed;
    let version = listed.version.to_string();
    let (line, action) = match &app.offer {
        Offer::Install => (listed.summary.clone().unwrap_or(version), RowAction::Get),
        Offer::Update { installed } => {
            (words::update_detail(&version, installed), RowAction::Update)
        }
        Offer::Installed => (
            listed.summary.clone().unwrap_or(version),
            RowAction::Installed,
        ),
    };
    let operation = library.operation(&listed.id);
    let action = match operation.and_then(Progress::of) {
        Some(progress) => RowAction::Installing {
            progress,
            status: words::status(operation, None).unwrap_or_default(),
        },
        None => action,
    };
    let listed_icon = listed
        .icon
        .as_deref()
        .and_then(|icon| library.picture(&app.source, icon));
    StoreApp {
        app: app.clone(),
        icon: listed_icon.or_else(|| library.icon(&listed.id)).cloned(),
        line,
        action,
    }
}

/// An app's page in the store, as each layout shows it: what its source says of it.
#[derive(Clone, Debug)]
pub(crate) struct AppPage {
    /// The app as a row shows it: its icon, and what can be done with it.
    pub(crate) app: StoreApp,
    /// What it is, in a line.
    pub(crate) summary: Option<String>,
    pub(crate) publisher: Option<String>,
    /// Its screenshots in the order its source lists them, each once it is read.
    pub(crate) screenshots: Vec<Option<Arc<[u8]>>>,
    /// What it is, at length, a paragraph each.
    pub(crate) description: Vec<String>,
    /// What else is known of it, each under its label: its version, when that was released,
    /// its category and the source it is from.
    pub(crate) details: Vec<(&'static str, String)>,
}

/// The page of the app `id` in `library`'s app store; none where no source read lists it.
pub(crate) fn app_page(library: &Library, id: &ProgramId) -> Option<AppPage> {
    let app = library.listed_app(id)?;
    let listed = &app.listed;
    let screenshots = listed
        .screenshots
        .iter()
        .map(|screenshot| library.picture(&app.source, screenshot).cloned())
        .collect();
    let description = listed
        .description
        .iter()
        .flat_map(|description| description.split("\n\n"))
        .map(|paragraph| paragraph.trim().to_owned())
        .filter(|paragraph| !paragraph.is_empty())
        .collect();
    let version = match &app.offer {
        Offer::Update { installed } => words::update_detail(&listed.version.to_string(), installed),
        Offer::Install | Offer::Installed => listed.version.to_string(),
    };
    let released = listed
        .released
        .map(|released| released.strftime("%-d %B %Y").to_string());
    let source = library
        .sources()
        .iter()
        .find(|read| read.source == app.source)
        .map(source_name);
    let details = [
        (words::VERSION, Some(version)),
        (words::RELEASED, released),
        (
            words::CATEGORY,
            listed
                .category
                .map(|category| words::category(category).to_owned()),
        ),
        (words::SOURCE, source),
        (words::PUBLISHER_KEY, publisher_key(library, id)),
    ];
    Some(AppPage {
        summary: listed.summary.clone(),
        publisher: listed.publisher.clone(),
        screenshots,
        description,
        details: details
            .into_iter()
            .filter_map(|(label, value)| Some((label, value?)))
            .collect(),
        app: store_app(&app, library),
    })
}

/// The fingerprint of the key the installed app `id`'s updates must be signed with; none where
/// it is not installed from a package.
fn publisher_key(library: &Library, id: &ProgramId) -> Option<String> {
    let installed = (library.installed().iter()).find(|installed| installed.manifest.id() == id)?;
    Some(installed.publisher()?.fingerprint())
}

/// A source as the store's third place shows it: its logo, what it calls itself and how many
/// apps it lists, or what it says while it has none to show; and its address, for whoever asks.
#[derive(Clone, Debug)]
pub(crate) struct SourceRow {
    pub(crate) source: Source,
    /// The picture that stands for it, once read; none for one that has none, which shows a
    /// plain mark.
    pub(crate) logo: Option<Arc<[u8]>>,
    pub(crate) name: String,
    /// Its address, as its user types it.
    pub(crate) address: String,
    /// How many apps it lists; or that it is being read, or why it could not be.
    pub(crate) lists: Result<usize, String>,
}

/// The sources `library` holds, as the store's third place shows them.
fn source_rows(library: &Library) -> Vec<SourceRow> {
    let row = |read: &SourceListing| SourceRow {
        source: read.source.clone(),
        logo: library.source_logo(read).cloned(),
        name: source_name(read),
        address: read.source.to_string(),
        lists: match &read.listing {
            Listing::Reading => Err(words::READING.to_owned()),
            Listing::Failed(why) => Err(words::unreadable(why)),
            Listing::Read(apps) => Ok(apps.len()),
        },
    };
    library.sources().iter().map(row).collect()
}

/// What the store calls the source `read`: what it calls itself, or its address where it says
/// nothing, or was not read.
pub(crate) fn source_name(read: &SourceListing) -> String {
    read.name.clone().unwrap_or_else(|| read.source.to_string())
}
