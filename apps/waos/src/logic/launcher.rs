//! Pure view-model projection for the Launcher screen.

use std::collections::HashSet;

use waos_boot::{AppRunState, AppSource, AppStatus};

/// Visual run state of one app row in the Launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRowState {
    Stopped,
    Launching,
    Running,
}

/// Filter segment applied to the Launcher grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LauncherFilter {
    #[default]
    All,
    Running,
}

/// Arrow-key movement step inside the Launcher icon grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridStep {
    Left,
    Right,
    Up,
    Down,
}

/// Filters `rows` by run-state segment and case-insensitive substring query.
pub fn filter_launcher_rows(
    rows: &[AppRowModel],
    query: &str,
    filter: LauncherFilter,
) -> Vec<AppRowModel> {
    let needle = query.trim().to_ascii_lowercase();
    rows.iter()
        .filter(|row| match filter {
            LauncherFilter::All => true,
            LauncherFilter::Running => row.state == AppRowState::Running,
        })
        .filter(|row| {
            needle.is_empty()
                || row.name.to_ascii_lowercase().contains(&needle)
                || row.id.to_ascii_lowercase().contains(&needle)
                || row.source_label.to_ascii_lowercase().contains(&needle)
        })
        .cloned()
        .collect()
}

/// Responsive column count for the shared icon grid.
///
/// Phone/compact uses a fixed 4-column iOS home grid; desktop and tablet scale smoothly from 3 to
/// 7 columns with ~112pt minimum cell width.
pub fn grid_columns(available_width: f64, compact: bool) -> usize {
    if compact {
        return 4;
    }
    const MIN_CELL_WIDTH: f64 = 112.0;
    ((available_width / MIN_CELL_WIDTH).floor() as usize).clamp(3, 7)
}

/// Advances keyboard selection inside a `cols`-wide icon grid of `len` items.
///
/// Pressing `Up` from the first row returns `None` so focus can return to the search bar.
pub fn step_grid_selection(
    current: Option<usize>,
    len: usize,
    cols: usize,
    step: GridStep,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cols = cols.max(1);
    match (current, step) {
        (None, GridStep::Up) => None,
        (None, _) => Some(0),
        (Some(idx), GridStep::Left) => Some(idx.saturating_sub(1)),
        (Some(idx), GridStep::Right) => Some((idx + 1).min(len - 1)),
        (Some(idx), GridStep::Up) => idx.checked_sub(cols),
        (Some(idx), GridStep::Down) => Some((idx + cols).min(len - 1)),
    }
}

/// Projected data for a single row in the Launcher list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRowModel {
    pub id: String,
    pub name: String,
    pub source_label: String,
    pub state: AppRowState,
}

/// Complete, pure value snapshot rendered by `ui::launcher::LauncherPage`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherModel {
    pub rows: Vec<AppRowModel>,
    pub running_count: usize,
    pub error: Option<String>,
}

impl LauncherModel {
    pub fn subtitle(&self) -> String {
        format!("{} running · {} apps", self.running_count, self.rows.len())
    }
}

/// Projects `AppManager`'s catalog/run statuses plus transient UI state into a [`LauncherModel`].
pub fn project_launcher(
    apps: &[AppStatus],
    launching: &HashSet<String>,
    error: Option<&str>,
) -> LauncherModel {
    let mut running_count = 0;
    let rows = apps
        .iter()
        .map(|item| {
            let state = if item.state == AppRunState::Running {
                running_count += 1;
                AppRowState::Running
            } else if launching.contains(&item.entry.id) {
                AppRowState::Launching
            } else {
                AppRowState::Stopped
            };
            let source_label = match &item.entry.source {
                AppSource::LocalWasm { path } => path.display().to_string(),
                AppSource::Package { id } => format!("pkg://{id}"),
            };
            AppRowModel {
                id: item.entry.id.clone(),
                name: item.entry.name.clone(),
                source_label,
                state,
            }
        })
        .collect();

    LauncherModel {
        rows,
        running_count,
        error: error.map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use waos_boot::AppEntry;

    use super::*;

    #[test]
    fn projects_stopped_launching_running_and_counts() {
        let apps = vec![
            AppStatus {
                entry: AppEntry::local_wasm("hummingbird", "Hummingbird", "/apps/hummingbird.wasm"),
                state: AppRunState::Running,
            },
            AppStatus {
                entry: AppEntry::local_wasm("gpui-hello", "Gpui Hello", "/apps/gpui-hello.wasm"),
                state: AppRunState::Stopped,
            },
            AppStatus {
                entry: AppEntry::package("notes", "Notes", "dev.waos.notes"),
                state: AppRunState::Stopped,
            },
        ];
        let launching = HashSet::from(["gpui-hello".to_owned()]);

        let model = project_launcher(&apps, &launching, Some("disk full"));
        assert_eq!(model.running_count, 1);
        assert_eq!(model.subtitle(), "1 running · 3 apps");
        assert_eq!(model.error.as_deref(), Some("disk full"));
        assert_eq!(model.rows[0].state, AppRowState::Running);
        assert_eq!(model.rows[1].state, AppRowState::Launching);
        assert_eq!(model.rows[2].state, AppRowState::Stopped);
        assert_eq!(model.rows[2].source_label, "pkg://dev.waos.notes");
    }

    #[test]
    fn running_takes_precedence_over_launching() {
        let apps = vec![AppStatus {
            entry: AppEntry::local_wasm("demo", "Demo", "/demo.wasm"),
            state: AppRunState::Running,
        }];
        let launching = HashSet::from(["demo".to_owned()]);
        let model = project_launcher(&apps, &launching, None);
        assert_eq!(model.rows[0].state, AppRowState::Running);
        assert_eq!(model.running_count, 1);
    }

    #[test]
    fn filters_rows_by_query_and_running_segment() {
        let rows = vec![
            AppRowModel {
                id: "zed".to_owned(),
                name: "Zed".to_owned(),
                source_label: "/dist/zed.wasm".to_owned(),
                state: AppRowState::Running,
            },
            AppRowModel {
                id: "hummingbird".to_owned(),
                name: "Hummingbird".to_owned(),
                source_label: "/dist/hummingbird.wasm".to_owned(),
                state: AppRowState::Stopped,
            },
        ];

        assert_eq!(filter_launcher_rows(&rows, "", LauncherFilter::All).len(), 2);
        let running = filter_launcher_rows(&rows, "", LauncherFilter::Running);
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].id, "zed");

        let searched = filter_launcher_rows(&rows, "HUM", LauncherFilter::All);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, "hummingbird");
    }

    #[test]
    fn steps_grid_selection_across_rows_and_returns_to_search_from_top() {
        assert_eq!(grid_columns(390.0, true), 4);
        assert_eq!(grid_columns(712.0, false), 6);
        assert_eq!(grid_columns(280.0, false), 3);

        assert_eq!(step_grid_selection(None, 5, 3, GridStep::Down), Some(0));
        assert_eq!(step_grid_selection(Some(0), 5, 3, GridStep::Right), Some(1));
        assert_eq!(step_grid_selection(Some(1), 5, 3, GridStep::Down), Some(4));
        assert_eq!(step_grid_selection(Some(4), 5, 3, GridStep::Up), Some(1));
        assert_eq!(step_grid_selection(Some(1), 5, 3, GridStep::Up), None);
        assert_eq!(step_grid_selection(None, 0, 3, GridStep::Down), None);
    }
}
