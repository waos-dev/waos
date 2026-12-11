//! Native Waft Launcher UI hosted alongside guest GPU windows inside `DesktopClient`.

use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use waft::{
    App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BoxShape, Brightness,
    BuildContext, Center, Color, Column, CrossAxisAlignment, DecoratedBox, Directionality,
    EdgeInsetsGeometry, Expanded, FileType, FontWeight, Handle, IntoWidget, Listener,
    MainAxisAlignment, MainAxisSize, MultiViewApp, OpenOptions, Padding, PickedFile, Row, Shell,
    SingleChildScrollView, SizedBox, State, StateData, StatefulWidget, Text, TextDirection,
    TextOverflow, TextStyle, ViewId, WidgetRef, WindowConfig, run_widget, state_accessors,
};
use waft_cupertino::{CupertinoButton, CupertinoButtonSize, CupertinoTheme, CupertinoThemeData};
use waft_embedder::PlatformRef;
use waos_boot::{AppEntry, AppManager, AppRunState, AppSource, AppStatus};

const LAUNCHER_VIEW_TAG: &str = "waos:launcher";

const BG_COLOR: Color = Color::from_argb(255, 24, 24, 27);
const CARD_COLOR: Color = Color::from_argb(255, 36, 36, 40);
const BORDER_COLOR: Color = Color::from_argb(255, 58, 58, 64);
const TEXT_PRIMARY: Color = Color::from_argb(255, 244, 244, 246);
const TEXT_MUTED: Color = Color::from_argb(255, 161, 161, 170);
const DOT_RUNNING: Color = Color::from_argb(255, 52, 211, 153);
const DOT_STOPPED: Color = Color::from_argb(255, 82, 82, 91);
const ACCENT_DANGER: Color = Color::from_argb(255, 248, 113, 113);
const ERROR_BG: Color = Color::from_argb(255, 69, 24, 24);

/// Creates the native Waft [`Shell`] hosting the WaOS Launcher window.
pub fn create_shell(
    platform: PlatformRef,
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
) -> Shell {
    Shell::new(platform, move |app| {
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

        let build_manager = manager.clone();
        let build_runtime = runtime.clone();
        let close_manager = manager;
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
                        LauncherHome {
                            manager: build_manager.clone(),
                            runtime: build_runtime.clone(),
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
            close_manager.stop_all();
            if let Some(exit) = app.platform().app_exit() {
                exit.quit(0);
            } else {
                std::process::exit(0);
            }
        }));
        run_widget(app, views.into_widget());
    })
}

struct LauncherHome {
    manager: Arc<AppManager>,
    runtime: tokio::runtime::Handle,
    view_id: ViewId,
}

impl fmt::Debug for LauncherHome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherHome").finish_non_exhaustive()
    }
}

impl StatefulWidget for LauncherHome {
    type State = LauncherHomeState;

    fn create_state(&self) -> LauncherHomeState {
        LauncherHomeState {
            state: StateData::new(),
            apps: self.manager.apps(),
            launching: HashSet::new(),
            error: None,
        }
    }
}

struct LauncherHomeState {
    state: StateData<LauncherHome>,
    apps: Vec<AppStatus>,
    launching: HashSet<String>,
    error: Option<String>,
}

impl LauncherHomeState {
    fn refresh(self: Handle<Self>, app: &mut App) {
        let apps = self.widget(app).manager.apps();
        self.set_state(app, |s| s.apps = apps);
    }

    fn set_error(self: Handle<Self>, app: &mut App, msg: Option<String>) {
        self.set_state(app, |s| s.error = msg);
    }

    fn pick_and_add_wasm(self: Handle<Self>, app: &mut App) {
        let platform = app.platform();
        let Some(dialogs) = platform.file_dialogs() else {
            self.set_error(
                app,
                Some("File dialogs are not supported on this platform".to_owned()),
            );
            return;
        };
        let parent = Some(self.widget(app).view_id);
        let manager = self.widget(app).manager.clone();
        let options = OpenOptions {
            confirm_label: Some("Add".to_owned()),
            types: vec![FileType {
                label: "WebAssembly Component".to_owned(),
                extensions: vec!["wasm".to_owned()],
                mime_types: vec!["application/wasm".to_owned()],
            }],
            ..OpenOptions::default()
        };
        let fut = dialogs.open_file(parent, options);
        app.spawn(async move |cx| {
            let result = match fut.await {
                Ok(Some(PickedFile::Path(path))) => {
                    manager.register(AppEntry::from_wasm_path(path))
                }
                Ok(Some(PickedFile::Handle(_) | PickedFile::Stream(_))) => {
                    Err("Only local filesystem .wasm paths are supported right now".to_owned())
                }
                Ok(None) => Ok(()),
                Err(err) => Err(format!("Failed to pick file: {err}")),
            };
            if let Err(err) = result {
                cx.update(|app| {
                    if self.mounted(app) {
                        self.set_error(app, Some(err));
                    }
                });
            }
        });
    }

    fn launch_or_focus(self: Handle<Self>, app: &mut App, app_id: String) {
        let manager = self.widget(app).manager.clone();
        let runtime = self.widget(app).runtime.clone();
        let already_running = manager.is_running(&app_id);

        if !already_running {
            let id_mark = app_id.clone();
            self.set_state(app, |s| {
                s.launching.insert(id_mark);
                s.error = None;
            });
        }

        let id_task = app_id.clone();
        let join = runtime.spawn(async move { manager.focus_or_launch(&id_task).await });
        app.spawn(async move |cx| {
            let outcome = match join.await {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(err)) => Err(err),
                Err(err) => Err(format!("launch task failed: {err}")),
            };
            cx.update(|app| {
                if !self.mounted(app) {
                    return;
                }
                self.set_state(app, |s| {
                    s.launching.remove(&app_id);
                    if let Err(err) = outcome {
                        s.error = Some(err);
                    }
                });
            });
        });
    }

    fn stop_app(self: Handle<Self>, app: &mut App, app_id: &str) {
        self.widget(app).manager.stop(app_id);
    }

    fn remove_app(self: Handle<Self>, app: &mut App, app_id: &str) {
        if let Err(err) = self.widget(app).manager.remove(app_id) {
            self.set_error(app, Some(err));
        }
    }
}

impl State for LauncherHomeState {
    type Widget = LauncherHome;
    state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let mut changes = self.widget(app).manager.subscribe_changes();
        app.spawn(async move |cx| {
            while changes.changed().await.is_ok() {
                cx.update(|app| {
                    if self.mounted(app) {
                        self.refresh(app);
                    }
                });
            }
        });
    }

    fn build(self: Handle<Self>, app: &mut App, _context: BuildContext) -> WidgetRef {
        let state = app.get(self);
        let apps = state.apps.clone();
        let launching = state.launching.clone();
        let error = state.error.clone();

        let running_count = apps
            .iter()
            .filter(|a| a.state == AppRunState::Running)
            .count();

        let mut body = Vec::new();
        body.push(header_bar(self, apps.len(), running_count));
        if let Some(msg) = error {
            body.push(error_banner(self, msg));
        }
        body.push(
            Expanded::new(if apps.is_empty() {
                empty_state()
            } else {
                app_list(self, &apps, &launching)
            })
            .into_widget(),
        );

        DecoratedBox::new(BoxDecoration::new().color(BG_COLOR))
            .child(
                Padding::new(EdgeInsetsGeometry::all(20.0)).child(
                    Column::new()
                        .cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .spacing(16.0)
                        .children(body),
                ),
            )
            .into_widget()
    }
}

fn header_bar(state: Handle<LauncherHomeState>, total: usize, running: usize) -> WidgetRef {
    let subtitle = format!("{running} running · {total} apps");
    let add_btn = CupertinoButton::filled(
        Text::new("Add .wasm...")
            .style(
                TextStyle::new()
                    .font_size(13.0)
                    .font_weight(FontWeight::W600),
            )
            .into_widget(),
        Some(Listener::new(move |app| state.pick_and_add_wasm(app))),
    )
    .size_style(CupertinoButtonSize::Small)
    .into_widget();

    Row::new()
        .main_axis_alignment(MainAxisAlignment::SpaceBetween)
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .children([
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Start)
                .main_axis_size(MainAxisSize::Min)
                .spacing(2.0)
                .children([
                    Text::new("WaOS")
                        .style(
                            TextStyle::new()
                                .font_size(22.0)
                                .font_weight(FontWeight::W700)
                                .color(TEXT_PRIMARY),
                        )
                        .into_widget(),
                    Text::new(subtitle)
                        .style(TextStyle::new().font_size(12.0).color(TEXT_MUTED))
                        .into_widget(),
                ])
                .into_widget(),
            add_btn,
        ])
        .into_widget()
}

fn error_banner(state: Handle<LauncherHomeState>, message: String) -> WidgetRef {
    let dismiss = CupertinoButton::new(
        Text::new("Dismiss")
            .style(TextStyle::new().font_size(12.0).color(ACCENT_DANGER))
            .into_widget(),
        Some(Listener::new(move |app| state.set_error(app, None))),
    )
    .size_style(CupertinoButtonSize::Small)
    .into_widget();

    DecoratedBox::new(
        BoxDecoration::new()
            .color(ERROR_BG)
            .border_radius(BorderRadius::circular(8.0))
            .border(Border::all(
                ACCENT_DANGER,
                1.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            )),
    )
    .child(
        Padding::new(EdgeInsetsGeometry::symmetric(8.0, 12.0)).child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([
                    Expanded::new(
                        Text::new(message)
                            .style(TextStyle::new().font_size(12.0).color(TEXT_PRIMARY))
                            .into_widget(),
                    )
                    .into_widget(),
                    dismiss,
                ]),
        ),
    )
    .into_widget()
}

fn empty_state() -> WidgetRef {
    Center::new()
        .child(
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(6.0)
                .children([
                    Text::new("No apps registered yet")
                        .style(
                            TextStyle::new()
                                .font_size(15.0)
                                .font_weight(FontWeight::W600)
                                .color(TEXT_PRIMARY),
                        )
                        .into_widget(),
                    Text::new("Click \"Add .wasm...\" to register a WebAssembly app.")
                        .style(TextStyle::new().font_size(13.0).color(TEXT_MUTED))
                        .into_widget(),
                ]),
        )
        .into_widget()
}

fn app_list(
    state: Handle<LauncherHomeState>,
    apps: &[AppStatus],
    launching: &HashSet<String>,
) -> WidgetRef {
    let rows: Vec<WidgetRef> = apps
        .iter()
        .map(|item| app_row(state, item, launching.contains(&item.entry.id)))
        .collect();
    SingleChildScrollView::new()
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .spacing(10.0)
                .children(rows),
        )
        .into_widget()
}

fn app_row(state: Handle<LauncherHomeState>, item: &AppStatus, is_launching: bool) -> WidgetRef {
    let running = item.state == AppRunState::Running;
    let dot_color = if running { DOT_RUNNING } else { DOT_STOPPED };
    let source_label = match &item.entry.source {
        AppSource::LocalWasm { path } => path.display().to_string(),
        AppSource::Package { id } => format!("pkg://{id}"),
    };

    let dot = SizedBox::new()
        .width(10.0)
        .height(10.0)
        .child(DecoratedBox::new(
            BoxDecoration::new()
                .color(dot_color)
                .shape(BoxShape::Circle),
        ))
        .into_widget();

    let info = Expanded::new(
        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Start)
            .main_axis_size(MainAxisSize::Min)
            .spacing(2.0)
            .children([
                Text::new(item.entry.name.clone())
                    .style(
                        TextStyle::new()
                            .font_size(14.0)
                            .font_weight(FontWeight::W600)
                            .color(TEXT_PRIMARY),
                    )
                    .overflow(TextOverflow::Ellipsis)
                    .max_lines(1)
                    .into_widget(),
                Text::new(source_label)
                    .style(TextStyle::new().font_size(11.0).color(TEXT_MUTED))
                    .overflow(TextOverflow::Ellipsis)
                    .max_lines(1)
                    .into_widget(),
            ])
            .into_widget(),
    )
    .into_widget();

    let actions = app_row_actions(state, &item.entry.id, running, is_launching);

    DecoratedBox::new(
        BoxDecoration::new()
            .color(CARD_COLOR)
            .border_radius(BorderRadius::circular(10.0))
            .border(Border::all(
                BORDER_COLOR,
                1.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            )),
    )
    .child(
        Padding::new(EdgeInsetsGeometry::symmetric(12.0, 14.0)).child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([dot, info, actions]),
        ),
    )
    .into_widget()
}

fn app_row_actions(
    state: Handle<LauncherHomeState>,
    app_id: &str,
    running: bool,
    is_launching: bool,
) -> WidgetRef {
    let mut buttons = Vec::new();

    if is_launching {
        buttons.push(
            CupertinoButton::tinted(
                Text::new("Starting...")
                    .style(TextStyle::new().font_size(12.0))
                    .into_widget(),
                None,
            )
            .size_style(CupertinoButtonSize::Small)
            .into_widget(),
        );
    } else if running {
        let focus_id = app_id.to_owned();
        buttons.push(
            CupertinoButton::tinted(
                Text::new("Focus")
                    .style(TextStyle::new().font_size(12.0))
                    .into_widget(),
                Some(Listener::new(move |app| {
                    state.launch_or_focus(app, focus_id.clone());
                })),
            )
            .size_style(CupertinoButtonSize::Small)
            .into_widget(),
        );

        let stop_id = app_id.to_owned();
        buttons.push(
            CupertinoButton::new(
                Text::new("Stop")
                    .style(TextStyle::new().font_size(12.0).color(ACCENT_DANGER))
                    .into_widget(),
                Some(Listener::new(move |app| state.stop_app(app, &stop_id))),
            )
            .size_style(CupertinoButtonSize::Small)
            .into_widget(),
        );
    } else {
        let launch_id = app_id.to_owned();
        buttons.push(
            CupertinoButton::filled(
                Text::new("Launch")
                    .style(TextStyle::new().font_size(12.0))
                    .into_widget(),
                Some(Listener::new(move |app| {
                    state.launch_or_focus(app, launch_id.clone());
                })),
            )
            .size_style(CupertinoButtonSize::Small)
            .into_widget(),
        );

        let remove_id = app_id.to_owned();
        buttons.push(
            CupertinoButton::new(
                Text::new("Remove")
                    .style(TextStyle::new().font_size(12.0).color(TEXT_MUTED))
                    .into_widget(),
                Some(Listener::new(move |app| state.remove_app(app, &remove_id))),
            )
            .size_style(CupertinoButtonSize::Small)
            .into_widget(),
        );
    }

    Row::new()
        .main_axis_size(MainAxisSize::Min)
        .spacing(6.0)
        .children(buttons)
        .into_widget()
}
