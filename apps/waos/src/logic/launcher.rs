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
}
