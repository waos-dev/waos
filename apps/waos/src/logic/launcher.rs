//! Pure view-model projection for the Launcher screen.

use std::collections::HashSet;
use std::sync::Arc;

use waos_boot::{AppRunState, AppSource, AppStatus};

/// Visual run state of one app row in the Launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppRowState {
    Stopped,
    Launching,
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

/// Filters `rows` by case-insensitive substring query against name, id, or source path.
pub fn filter_launcher_rows(rows: &[AppRowModel], query: &str) -> Vec<AppRowModel> {
    let needle = query.trim().to_ascii_lowercase();
    rows.iter()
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
    pub version: Option<String>,
    pub description: Option<String>,
    pub icon_bytes: Option<Arc<[u8]>>,
    pub source_label: String,
    pub state: AppRowState,
}

/// Structured user-facing error rendered inside a unified `WaosAlert`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherError {
    pub title: String,
    pub message: String,
    pub detail: Option<String>,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
}

impl LauncherError {
    /// Builds a calm, human-readable alert model from a raw runtime or I/O error string.
    pub fn from_raw(title: impl Into<String>, raw: &str) -> Self {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        let title = title.into();

        if lower.contains("unlinked imports") || lower.contains("type mismatch") {
            return Self {
                title,
                message: "This app was built for an incompatible WaOS interface version and needs to be rebuilt."
                    .to_owned(),
                detail: Some(compact_detail(trimmed)),
                app_id: None,
                app_name: None,
            };
        }
        if lower.contains("no such file") || lower.contains("not found") {
            return Self {
                title,
                message: "The app file could not be found.".to_owned(),
                detail: Some(compact_detail(trimmed)),
                app_id: None,
                app_name: None,
            };
        }

        Self {
            title,
            message: strip_leading_noise(trimmed).to_owned(),
            detail: None,
            app_id: None,
            app_name: None,
        }
    }

    /// Associates this error with a specific app so desktop alerts can display its icon.
    pub fn for_app(mut self, app_id: impl Into<String>, app_name: impl Into<String>) -> Self {
        self.app_id = Some(app_id.into());
        self.app_name = Some(app_name.into());
        self
    }
}

fn compact_detail(raw: &str) -> String {
    strip_leading_noise(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_leading_noise(mut raw: &str) -> &str {
    for prefix in [
        "failed to compile component: ",
        "failed to launch guest: ",
        "failed to install .wapk: ",
        "failed to install .wasm: ",
    ] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            raw = rest;
        }
    }
    raw
}

/// Complete, pure value snapshot rendered by `ui::launcher::LauncherPage`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherModel {
    pub rows: Vec<AppRowModel>,
    pub running_count: usize,
    pub error: Option<LauncherError>,
}

/// Projects `AppManager`'s catalog/run statuses plus transient UI state into a [`LauncherModel`].
pub fn project_launcher(
    apps: &[AppStatus],
    launching: &HashSet<String>,
    error: Option<&LauncherError>,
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
                version: item.version.clone(),
                description: item.description.clone(),
                icon_bytes: item.icon_bytes.clone(),
                source_label,
                state,
            }
        })
        .collect();

    LauncherModel {
        rows,
        running_count,
        error: error.cloned(),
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
                version: None,
                description: None,
                icon_bytes: None,
            },
            AppStatus {
                entry: AppEntry::local_wasm("gpui-hello", "Gpui Hello", "/apps/gpui-hello.wasm"),
                state: AppRunState::Stopped,
                version: None,
                description: None,
                icon_bytes: None,
            },
            AppStatus {
                entry: AppEntry::package("notes", "Notes", "dev.waos.notes"),
                state: AppRunState::Stopped,
                version: Some("1.0.0".to_owned()),
                description: Some("Fast notes".to_owned()),
                icon_bytes: Some(Arc::from(&b"png"[..])),
            },
        ];
        let launching = HashSet::from(["gpui-hello".to_owned()]);

        let err = LauncherError::from_raw("Unable to Open “Demo”", "disk full");
        let model = project_launcher(&apps, &launching, Some(&err));
        assert_eq!(model.running_count, 1);
        assert_eq!(model.error.as_ref(), Some(&err));

        let incompatible = LauncherError::from_raw(
            "Unable to Open “Hummingbird”",
            "failed to compile component: unlinked imports: instance `wasdk:views/views@0.1.0`",
        );
        assert!(incompatible.message.contains("incompatible WaOS interface"));
        assert!(
            incompatible
                .detail
                .as_deref()
                .unwrap()
                .contains("unlinked imports")
        );
        assert_eq!(model.rows[0].state, AppRowState::Running);
        assert_eq!(model.rows[1].state, AppRowState::Launching);
        assert_eq!(model.rows[2].state, AppRowState::Stopped);
        assert_eq!(model.rows[2].source_label, "pkg://dev.waos.notes");
        assert_eq!(model.rows[2].version.as_deref(), Some("1.0.0"));
        assert_eq!(model.rows[2].icon_bytes.as_deref(), Some(&b"png"[..]));
    }

    #[test]
    fn running_takes_precedence_over_launching() {
        let apps = vec![AppStatus {
            entry: AppEntry::local_wasm("demo", "Demo", "/demo.wasm"),
            state: AppRunState::Running,
            version: None,
            description: None,
            icon_bytes: None,
        }];
        let launching = HashSet::from(["demo".to_owned()]);
        let model = project_launcher(&apps, &launching, None);
        assert_eq!(model.rows[0].state, AppRowState::Running);
        assert_eq!(model.running_count, 1);
    }

    #[test]
    fn filters_rows_by_query() {
        let rows = vec![
            AppRowModel {
                id: "zed".to_owned(),
                name: "Zed".to_owned(),
                version: None,
                description: None,
                icon_bytes: None,
                source_label: "/dist/zed.wasm".to_owned(),
                state: AppRowState::Running,
            },
            AppRowModel {
                id: "hummingbird".to_owned(),
                name: "Hummingbird".to_owned(),
                version: None,
                description: None,
                icon_bytes: None,
                source_label: "/dist/hummingbird.wasm".to_owned(),
                state: AppRowState::Stopped,
            },
        ];

        assert_eq!(filter_launcher_rows(&rows, "").len(), 2);

        let searched = filter_launcher_rows(&rows, "HUM");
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
