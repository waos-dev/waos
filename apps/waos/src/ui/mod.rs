//! Waft shell assembly connecting `state` (`Entity<LauncherState>`) to pure `ui` widgets.

pub mod launcher;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{
    App, Brightness, BuildContext, Directionality, Entity, IntoWidget, Listener, MultiViewApp,
    Shell, StatelessWidget, TextDirection, ViewId, WidgetRef, WindowConfig, run_widget,
};
use waft_cupertino::{CupertinoTheme, CupertinoThemeData};
use waft_embedder::PlatformRef;
use waos_boot::AppManager;

use crate::state::launcher::LauncherState;
use crate::ui::launcher::LauncherPage;

const LAUNCHER_VIEW_TAG: &str = "waos:launcher";

/// Creates the native Waft [`Shell`] hosting the WaOS Launcher window.
pub fn create_shell(
    platform: PlatformRef,
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
) -> Shell {
    Shell::new(platform, move |app| {
        let state = app.new_entity(|cx| LauncherState::new(manager, runtime, cx));

        let config = WindowConfig {
            title: "WaOS".to_owned(),
            size: [640.0, 480.0],
            ..WindowConfig::default()
        };
        if let Err(err) = app
            .platform()
            .request_view(config, Some(LAUNCHER_VIEW_TAG.to_owned()))
        {
            tracing::error!("failed to open launcher window: {err}");
        }

        let build_state = state.clone();
        let close_state = state;
        let views = MultiViewApp::new(move |_app, view| {
            // Only mount Waft widgets on our Launcher view; guest GPU views return `None`.
            if view.initial_data().as_deref() != Some(LAUNCHER_VIEW_TAG) {
                return None;
            }
            Some(
                Directionality::new(
                    TextDirection::Ltr,
                    CupertinoTheme::new(
                        CupertinoThemeData::new().with_brightness(Brightness::Dark),
                        LauncherReader {
                            state: build_state.clone(),
                            view_id: view.id(),
                        }
                        .into_widget(),
                    )
                    .into_widget(),
                )
                .into_widget(),
            )
        })
        .on_close_requested(Rc::new(move |app, _view| {
            close_state.read(app).stop_all();
            if let Some(exit) = app.platform().app_exit() {
                exit.quit(0);
            } else {
                std::process::exit(0);
            }
        }));
        run_widget(app, views.into_widget());
    })
}

/// Thin reactive bridge reading `Entity<LauncherState>` and feeding values + callbacks into
/// [`LauncherPage`].
struct LauncherReader {
    state: Entity<LauncherState>,
    view_id: ViewId,
}

impl fmt::Debug for LauncherReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherReader").finish_non_exhaustive()
    }
}

impl StatelessWidget for LauncherReader {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        let model = self.state.read(app).model();
        let add_state = self.state.clone();
        let view_id = self.view_id;
        let launch_state = self.state.clone();
        let stop_state = self.state.clone();
        let remove_state = self.state.clone();
        let dismiss_state = self.state.clone();

        LauncherPage {
            model,
            on_add_wasm: Listener::new(move |app| {
                add_state.update(app, |s, cx| s.pick_and_add_wasm(Some(view_id), cx));
            }),
            on_launch_or_focus: Rc::new(move |app, id| {
                launch_state.update(app, |s, cx| s.launch_or_focus(id, cx));
            }),
            on_stop: Rc::new(move |app, id| {
                stop_state.update(app, |s, cx| s.stop(&id, cx));
            }),
            on_remove: Rc::new(move |app, id| {
                remove_state.update(app, |s, cx| s.remove(&id, cx));
            }),
            on_dismiss_error: Listener::new(move |app| {
                dismiss_state.update(app, |s, cx| s.dismiss_error(cx));
            }),
        }
        .into_widget()
    }
}
