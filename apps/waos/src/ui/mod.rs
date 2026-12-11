//! Waft shell UI assembly mounting both the Launcher window and guest `ProgramCanvas` windows
//! inside one unified `MultiViewApp`.

pub mod launcher;
pub mod permission_dialog;
pub mod program_canvas;
mod program_text_input;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{
    App, Brightness, BuildContext, Directionality, Entity, IntoWidget, Listener, MultiViewApp,
    StatelessWidget, TextDirection, ViewId, WidgetRef, WindowConfig, run_widget,
};
use waft_cupertino::{CupertinoTheme, CupertinoThemeData};
use waos_cap_permissions::Decision;

use crate::host::WaftPrompter;
use crate::state::guest_views::GuestViews;
use crate::state::launcher::LauncherState;
use crate::ui::launcher::LauncherPage;
use crate::ui::permission_dialog::PermissionDialog;
use crate::ui::program_canvas::ProgramCanvas;

const LAUNCHER_VIEW_TAG: &str = "waos:launcher";

/// Opens the Launcher window (if `show_launcher` is true) and mounts the unified `MultiViewApp`
/// rendering both the Launcher and every guest app's [`ProgramCanvas`].
pub fn mount_shell(
    app: &mut App,
    launcher_state: Option<Entity<LauncherState>>,
    guest_views: Entity<GuestViews>,
    prompter: Arc<WaftPrompter>,
) {
    if launcher_state.is_some() {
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
    }

    let close_launcher = launcher_state.clone();
    let close_guests = guest_views.clone();
    let close_prompter = prompter.clone();
    let views = MultiViewApp::new(move |app, view| {
        if view.initial_data().as_deref() == Some(LAUNCHER_VIEW_TAG) {
            let state = launcher_state.as_ref()?.clone();
            return Some(
                Directionality::new(
                    TextDirection::Ltr,
                    CupertinoTheme::new(
                        CupertinoThemeData::new().with_brightness(Brightness::Dark),
                        LauncherReader {
                            state,
                            view_id: view.id(),
                        }
                        .into_widget(),
                    )
                    .into_widget(),
                )
                .into_widget(),
            );
        }

        if let Some(prompt_id) = WaftPrompter::parse_view_tag(view.initial_data().as_deref()) {
            let model = prompter.model(prompt_id)?;
            let view_id = view.id();
            let allow_prompter = prompter.clone();
            let deny_prompter = prompter.clone();
            return Some(
                Directionality::new(
                    TextDirection::Ltr,
                    CupertinoTheme::new(
                        CupertinoThemeData::new().with_brightness(Brightness::Dark),
                        PermissionDialog {
                            model,
                            on_allow: Listener::new(move |app| {
                                allow_prompter.resolve(prompt_id, Decision::Allow, app, view_id);
                            }),
                            on_deny: Listener::new(move |app| {
                                deny_prompter.resolve(prompt_id, Decision::Deny, app, view_id);
                            }),
                        }
                        .into_widget(),
                    )
                    .into_widget(),
                )
                .into_widget(),
            );
        }

        if guest_views.read(app).is_guest_view(view.id()) {
            return Some(
                GuestCanvasReader {
                    guest_views: guest_views.clone(),
                    view_id: view.id(),
                }
                .into_widget(),
            );
        }

        None
    })
    .on_close_requested(Rc::new(move |app, view| {
        if view.initial_data().as_deref() == Some(LAUNCHER_VIEW_TAG) {
            if let Some(state) = &close_launcher {
                state.read(app).stop_all();
            }
            if let Some(exit) = app.platform().app_exit() {
                exit.quit(0);
            } else {
                std::process::exit(0);
            }
            return;
        }
        if let Some(prompt_id) = WaftPrompter::parse_view_tag(view.initial_data().as_deref()) {
            close_prompter.resolve(prompt_id, Decision::Deny, app, view.id());
            return;
        }
        // Guest view close requests are already intercepted and forwarded to the guest by
        // `HostObserver::did_request_view_close`, so nothing else to do here.
        let _ = &close_guests;
    }));
    run_widget(app, views.into_widget());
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

/// Thin reactive bridge reading `Entity<GuestViews>` so cursor updates rebuild `ProgramCanvas`.
struct GuestCanvasReader {
    guest_views: Entity<GuestViews>,
    view_id: ViewId,
}

impl fmt::Debug for GuestCanvasReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestCanvasReader")
            .field("view_id", &self.view_id)
            .finish()
    }
}

impl StatelessWidget for GuestCanvasReader {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        match self.guest_views.read(app).canvas(self.view_id) {
            Some(handle) => ProgramCanvas::new(handle).into_widget(),
            None => waft::SizedBox::new().into_widget(),
        }
    }
}
