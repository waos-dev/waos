//! The library's home: the programs installed as a grid of icons, each its icon with its name on
//! one line beneath and a dot under the name while it runs; while its code is compiled, as at its
//! install, the icon dimmed and Installing… in place of its name, as iOS shows an app it installs;
//! a tap opens it. An app installed for the first time has its tile from the moment its install is
//! asked for, its name under its icon as its install was asked with them, as a launcher shows an
//! app Android's installer puts in, and on its icon how far it is, as iOS's home screen shows an
//! app it downloads: the icon darkened, with a ring that fills as it downloads, or a spinner while
//! it installs, Downloading… and how far, or Installing…, being what is read aloud of it; it opens
//! and offers nothing until it is installed. With nothing installed, one line and a button to get
//! programs; while the user searches, as a phone's deck lets them from its bar, only the programs
//! searched for, and one line where none is. Above the grid, while any program records, who uses
//! the microphone or the camera. What is shared between the layouts is here: what the home is
//! handed (`HomeApps`), what each icon shows, and the grid's rows; the controls, sizes and colours
//! are each layout's (`cupertino`, `fluent`).
//!
//! The invariant: the home shows exactly the apps it is handed, those searched for while the user
//! searches, in the order of their names, and does nothing but through the callbacks it is
//! handed.

pub(crate) mod cupertino;
pub(crate) mod fluent;
pub(crate) mod icon_grid;
pub(crate) mod motion;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;

use waft::{
    App, BorderRadiusGeometry, BoxDecoration, BoxShape, BuildContext, Center, Color, Column,
    CrossAxisAlignment, DecoratedBox, Expanded, IntoWidget, MainAxisSize, Opacity, Row, Semantics,
    SizedBox, Stack, StatelessWidget, Text, TextAlign, TextOverflow, TextStyle, WidgetRef,
};
use waos::packages::{InstallProgress, InstallSessionInfo};
use waos_package::{Category, ProgramId};

use crate::state::library::{Library, PackageOperation};
use crate::ui::library::icon_actions::{IconAction, actions_offered};
use crate::ui::library::program_icon::{IconProgress, ProgramIcon, ProgressOverIcon};
use crate::ui::library::words;

/// One program as its icon on the home shows it, with what its icon offers: an installed one, or
/// one installed for the first time while its install is under way.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HomeEntry {
    pub(crate) id: ProgramId,
    pub(crate) name: String,
    /// The version installed; none while the app is installed for the first time.
    pub(crate) version: Option<String>,
    pub(crate) icon: Option<Arc<[u8]>>,
    pub(crate) category: Option<Category>,
    pub(crate) running: bool,
    /// What WaOS is doing to it, as optimizing its code after a compiler change (`words::status`).
    pub(crate) status: Option<String>,
    /// How far its first install is, which its icon shows over itself; none for an installed
    /// app.
    pub(crate) progress: Option<IconProgress>,
    /// What can be done to it from its icon now (`icon_actions`).
    pub(crate) actions: Vec<IconAction>,
}

/// What the home shows: the installed apps, those installed for the first time, those their user
/// starts most lately, and what the user narrows them to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HomeApps {
    /// Every installed app, in any order: the home orders them.
    pub(crate) installed: Vec<HomeEntry>,
    /// Every app installed for the first time, while its install is under way, in any order.
    pub(crate) installing: Vec<HomeEntry>,
    /// The installed apps their user starts most lately, the most started first.
    pub(crate) often_used: Vec<ProgramId>,
    /// What the user searches the apps for, as typed; empty for nothing.
    pub(crate) search: String,
    /// The category whose apps alone the home shows; none for every app.
    pub(crate) category: Option<Category>,
}

impl HomeApps {
    /// What `library` has the home show.
    pub(crate) fn of(library: &Library) -> HomeApps {
        let installed = library
            .installed()
            .iter()
            .map(|app| {
                let id = app.manifest.id();
                HomeEntry {
                    id: id.clone(),
                    name: app.name(),
                    version: Some(app.manifest.version().to_string()),
                    icon: library.icon(id).cloned(),
                    category: app.manifest.category(),
                    running: library.is_running(id),
                    status: words::status(library.operation(id), library.start_stage(id)),
                    progress: None,
                    actions: actions_offered(library, id),
                }
            })
            .collect();
        let installing = (library.first_installs().iter())
            .map(HomeEntry::installing)
            .collect();
        HomeApps {
            installed,
            installing,
            often_used: library.often_used().to_vec(),
            search: library.search().to_owned(),
            category: library.category(),
        }
    }

    /// The apps the home shows, in the order of their names whatever their case: those the user
    /// searches for, while the user searches, and those of the category the home shows alone,
    /// while it shows one.
    pub(crate) fn shown(&self) -> Vec<HomeEntry> {
        let mut shown: Vec<HomeEntry> = (self.installed.iter())
            .chain(&self.installing)
            .filter(|app| is_searched_for(&app.name, &self.search))
            .filter(|app| {
                self.category
                    .is_none_or(|shown| app.category == Some(shown))
            })
            .cloned()
            .collect();
        shown.sort_by_cached_key(|app| app.name.to_lowercase());
        shown
    }

    /// The apps of the home's first row: those their user starts most lately, the most started
    /// first; none while the user searches or the home shows one category, where it shows what
    /// was asked for alone.
    pub(crate) fn often_used_shown(&self) -> Vec<HomeEntry> {
        if self.is_narrowed() {
            return Vec::new();
        }
        self.often_used
            .iter()
            .filter_map(|id| self.installed.iter().find(|app| app.id == *id))
            .cloned()
            .collect()
    }

    /// The categories the installed apps are filed under, each once, in the order of their
    /// spellings: the ones the home offers to show alone.
    pub(crate) fn categories(&self) -> Vec<Category> {
        let filed: BTreeSet<Category> = self
            .installed
            .iter()
            .filter_map(|app| app.category)
            .collect();
        filed.into_iter().collect()
    }

    /// Whether the user searches the apps for something.
    pub(crate) fn is_searched(&self) -> bool {
        !self.search.trim().is_empty()
    }

    /// Whether the home shows only some of the apps: those searched for, or one category's.
    fn is_narrowed(&self) -> bool {
        self.is_searched() || self.category.is_some()
    }
}

impl HomeEntry {
    /// The app of `session`, an install under way of an app not installed yet: the name and icon
    /// its install was asked with, as a launcher shows an app Android's installer puts in from
    /// its session's (`PackageInstaller.SessionInfo`), or its id where it was given no name, and
    /// how far the install is, on its icon and in words.
    pub(crate) fn installing(session: &InstallSessionInfo) -> HomeEntry {
        let operation = PackageOperation::of(session.progress);
        let progress = match session.progress {
            InstallProgress::Receiving {
                received,
                total: Some(total),
            } if total > 0 => IconProgress::Determinate(received as f64 / total as f64),
            InstallProgress::Receiving { .. } | InstallProgress::Installing => {
                IconProgress::Indeterminate
            }
        };
        HomeEntry {
            id: session.app.clone(),
            name: (session.name.clone()).unwrap_or_else(|| session.app.to_string()),
            version: None,
            icon: session.icon.clone(),
            category: None,
            running: false,
            status: words::status(Some(operation), None),
            progress: Some(progress),
            actions: Vec::new(),
        }
    }

    /// Whether the app is installed: one installed for the first time opens and offers nothing
    /// until it is.
    pub(crate) fn is_installed(&self) -> bool {
        self.version.is_some()
    }
}

/// Whether a program named `name` is one a user who typed `search` searches for: one whose name
/// has what was typed in it, whatever the case of either; every program, while nothing is typed.
pub(crate) fn is_searched_for(name: &str, search: &str) -> bool {
    name.to_lowercase()
        .contains(search.trim().to_lowercase().as_str())
}

/// How an icon's name and its running dot sit under it, in a layout's sizes and colours.
#[derive(Clone, Debug)]
pub(crate) struct TileLook {
    pub(crate) name_style: TextStyle,
    /// Between the icon and its name.
    pub(crate) name_gap: f64,
    pub(crate) dot_color: Color,
}

/// How large the running dot is, and how far under the name.
const DOT_SIDE: f64 = 4.0;
const DOT_GAP: f64 = 3.0;

/// How much of an icon shows while WaOS works on its program.
const INSTALLING_OPACITY: f64 = 0.5;

/// An icon with its name beneath on one line, cut with an ellipsis, and the running dot under the
/// name while the program runs; the dot's room is kept when it does not, so names line up. The
/// name takes the tile's whole width, centred in it. While WaOS works on the program, the icon is
/// dimmed and what it does, Optimizing… or Removing…, stands in place of the name; while it is
/// installed for the first time, the icon shows how far its install is over itself, as iOS's
/// home screen shows an app it downloads, its name stays, and what WaOS does is what is read
/// aloud of the icon.
#[derive(Clone, Debug)]
pub(crate) struct IconTile {
    pub(crate) icon: ProgramIcon,
    pub(crate) name: String,
    pub(crate) running: bool,
    /// What WaOS is doing to the program (`words::status`).
    pub(crate) status: Option<String>,
    /// How far the program's first install is, which its icon shows.
    pub(crate) progress: Option<IconProgress>,
    pub(crate) look: TileLook,
}

impl StatelessWidget for IconTile {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let side = self.icon.side;
        let icon = self.icon.clone().into_widget();
        let (icon, name) = match (&self.status, self.progress) {
            (status, Some(progress)) => {
                let over = ProgressOverIcon { progress, side };
                let shown = Stack::new().children([icon, over.into_widget()]);
                let said = Semantics::new()
                    .label(status.clone().unwrap_or_default())
                    .child(shown);
                (said.into_widget(), self.name.clone())
            }
            (Some(status), None) => {
                let dimmed = Opacity::new(INSTALLING_OPACITY).child(icon);
                (dimmed.into_widget(), status.clone())
            }
            (None, None) => (icon, self.name.clone()),
        };
        let name = Text::new(name)
            .style(self.look.name_style.clone())
            .max_lines(1)
            .soft_wrap(false)
            .overflow(TextOverflow::Ellipsis)
            .text_align(TextAlign::Center);
        let dot = if self.running {
            RunningDot {
                color: self.look.dot_color,
            }
            .into_widget()
        } else {
            SizedBox::new().height(DOT_SIDE).into_widget()
        };
        Column::new()
            .main_axis_size(MainAxisSize::Min)
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children([
                Center::new().child(icon).into_widget(),
                SizedBox::new().height(self.look.name_gap).into_widget(),
                name.into_widget(),
                SizedBox::new().height(DOT_GAP).into_widget(),
                Center::new().child(dot).into_widget(),
            ])
            .into_widget()
    }
}

/// The dot under a running program's name, as a Dock marks an app that runs.
#[derive(Clone, Debug)]
pub(crate) struct RunningDot {
    pub(crate) color: Color,
}

impl StatelessWidget for RunningDot {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let decoration = BoxDecoration {
            color: Some(self.color.into()),
            shape: BoxShape::Circle,
            ..BoxDecoration::default()
        };
        SizedBox::new()
            .width(DOT_SIDE)
            .height(DOT_SIDE)
            .child(DecoratedBox::new(decoration))
            .into_widget()
    }
}

/// `tiles` in rows of `columns`, each tile in a cell of equal width, the last row's empty cells
/// kept so its tiles stay in their columns.
pub(crate) fn grid_rows(tiles: Vec<WidgetRef>, columns: usize, row_gap: f64) -> Vec<WidgetRef> {
    let columns = columns.max(1);
    let mut rows = Vec::new();
    let mut tiles = tiles.into_iter().peekable();
    while tiles.peek().is_some() {
        let cells = (0..columns).map(|_| match tiles.next() {
            Some(tile) => Expanded::new(tile).into_widget(),
            None => Expanded::new(SizedBox::shrink()).into_widget(),
        });
        if !rows.is_empty() {
            rows.push(SizedBox::new().height(row_gap).into_widget());
        }
        rows.push(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Start)
                .children(cells.collect::<Vec<_>>())
                .into_widget(),
        );
    }
    rows
}

/// A rounded square of `color`, for a quiet banner's ground.
pub(crate) fn banner_ground(color: Color, radius: f64) -> BoxDecoration {
    BoxDecoration {
        color: Some(color.into()),
        border_radius: Some(BorderRadiusGeometry::circular(radius)),
        ..BoxDecoration::default()
    }
}
