//! Desktop Launcher UI built on native `waft-cupertino` and shared [`AppGrid`].
//!
//! Styled as a clean native macOS window with a single 52pt unified titlebar/toolbar
//! (`MacosTitleBar::Hidden { height: 52.0 }`) over OS vibrancy (`WindowBackground::Blurred`),
//! following system Light/Dark appearance automatically.

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use waft::{
    App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BuildContext, Center,
    ColoredBox, Column, CrossAxisAlignment, Curves, DecoratedBox, EdgeInsetsGeometry, Expanded,
    Focus, FocusNode, FocusNodeLeaf, FontWeight, FrameCallback, GestureDetector, GlobalKey, Handle,
    HitTestBehavior, Icon, IntoWidget, KeyEventResult, Listenable, Listener, MainAxisAlignment,
    MainAxisSize, MouseRegion, Padding, Ref, Row, SchedulerBinding, ScrollPositionAlignmentPolicy,
    Scrollable, SizedBox, State, StateData, StatefulWidget, StatelessWidget, Text,
    TextEditingController, TextEditingControllerLeaf, TextStyle, ValueChanged, WidgetRef,
};
use waft_cupertino::{
    CupertinoButton, CupertinoButtonSize, CupertinoIcons, CupertinoSearchTextField,
};
use waft_embedder::{TitleBarAction, WindowRef};
use waft_services::{KeyEvent, LogicalKeyboardKey, SystemMouseCursors};

use crate::logic::launcher::{
    GridStep, LauncherFilter, LauncherModel, filter_launcher_rows, step_grid_selection,
};
use crate::ui::app_grid::AppGrid;
use crate::ui::theme::{RADIUS_BUTTON, WaosTheme};

/// Unified macOS titlebar + toolbar height (matches Finder / Safari / System Settings).
pub const UNIFIED_TOOLBAR_HEIGHT: f64 = 52.0;

/// Horizontal clearance on macOS for the traffic-light buttons inside the 52pt titlebar band.
const MACOS_TRAFFIC_LIGHTS_INSET: f64 = 84.0;

/// Stateful Desktop Launcher view driven by [`LauncherModel`] and host callbacks.
pub struct LauncherPage {
    pub model: LauncherModel,
    /// Native window handle when running on desktop (drives unified titlebar drag & double-click).
    pub window: Option<WindowRef>,
    /// True when native OS vibrancy/blur is active behind this window.
    pub has_vibrancy: bool,
    /// True when the macOS traffic-light buttons sit inside the top unified toolbar band.
    pub inset_traffic_lights: bool,
    pub on_add_wasm: Listener,
    pub on_launch_or_focus: ValueChanged<String>,
    pub on_stop: ValueChanged<String>,
    pub on_remove: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for LauncherPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherPage")
            .field("model", &self.model)
            .field("has_vibrancy", &self.has_vibrancy)
            .field("inset_traffic_lights", &self.inset_traffic_lights)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for LauncherPage {
    type State = LauncherPageState;

    fn create_state(&self) -> LauncherPageState {
        LauncherPageState {
            state: StateData::new(),
            search_controller: None,
            search_focus: None,
            query: String::new(),
            filter: LauncherFilter::All,
            selected_index: None,
            selected_key: GlobalKey::new(),
            grid_columns: Rc::new(Cell::new(5)),
        }
    }
}

pub struct LauncherPageState {
    state: StateData<LauncherPage>,
    search_controller: Option<Ref<TextEditingController>>,
    search_focus: Option<Ref<FocusNode>>,
    query: String,
    filter: LauncherFilter,
    selected_index: Option<usize>,
    selected_key: GlobalKey,
    grid_columns: Rc<Cell<usize>>,
}

impl LauncherPageState {
    fn visible_rows(
        &self,
        app: &App,
        state_handle: Handle<Self>,
    ) -> Vec<crate::logic::launcher::AppRowModel> {
        let model = &state_handle.widget(app).model;
        filter_launcher_rows(&model.rows, &self.query, self.filter)
    }

    fn on_search_typed(self: Handle<Self>, app: &mut App) {
        let next = app
            .get(self)
            .search_controller
            .as_ref()
            .map(|c| c.text_value(app).to_owned())
            .unwrap_or_default();
        if app.get(self).query != next {
            self.set_state(app, |s| {
                s.query = next;
                s.selected_index = None;
            });
        }
    }

    fn toggle_running_filter(self: Handle<Self>, app: &mut App) {
        let next = match app.get(self).filter {
            LauncherFilter::All => LauncherFilter::Running,
            LauncherFilter::Running => LauncherFilter::All,
        };
        self.set_state(app, |s| {
            s.filter = next;
            s.selected_index = None;
        });
    }

    fn open_selected_or_first(self: Handle<Self>, app: &mut App) -> bool {
        let visible = app.get(self).visible_rows(app, self);
        let idx = app.get(self).selected_index.unwrap_or(0);
        let Some(target) = visible.get(idx).or_else(|| visible.first()) else {
            return false;
        };
        let id = target.id.clone();
        let cb = self.widget(app).on_launch_or_focus.clone();
        cb(app, id);
        true
    }

    fn step_selection(self: Handle<Self>, app: &mut App, step: GridStep) -> bool {
        let visible_len = app.get(self).visible_rows(app, self).len();
        let cols = app.get(self).grid_columns.get().max(1);
        let current = app.get(self).selected_index;
        let next = step_grid_selection(current, visible_len, cols, step);
        if next == current {
            return false;
        }
        self.set_state(app, |s| s.selected_index = next);
        if next.is_some() {
            self.scroll_selected_into_view(app);
        }
        true
    }

    fn scroll_selected_into_view(self: Handle<Self>, app: &mut App) {
        let key = app.get(self).selected_key.clone();
        SchedulerBinding::add_post_frame_callback(
            app,
            FrameCallback::new(move |app, _| {
                if let Some(ctx) = key.current_context(app) {
                    drop(Scrollable::ensure_visible(
                        app,
                        ctx,
                        0.15,
                        Duration::from_millis(160),
                        Curves::ease_out(),
                        ScrollPositionAlignmentPolicy::KeepVisibleAtEnd,
                    ));
                }
            }),
            None,
        );
    }

    fn handle_key(self: Handle<Self>, app: &mut App, event: &KeyEvent) -> KeyEventResult {
        if !matches!(event, KeyEvent::Down(_) | KeyEvent::Repeat(_)) {
            return KeyEventResult::Ignored;
        }
        let key = event.logical_key();
        let has_selection = app.get(self).selected_index.is_some();
        let query_empty = app.get(self).query.is_empty();

        if key == LogicalKeyboardKey::ARROW_DOWN {
            return if self.step_selection(app, GridStep::Down) {
                KeyEventResult::Handled
            } else {
                KeyEventResult::Ignored
            };
        }
        if key == LogicalKeyboardKey::ARROW_UP && has_selection {
            self.step_selection(app, GridStep::Up);
            return KeyEventResult::Handled;
        }
        if key == LogicalKeyboardKey::ARROW_LEFT && (has_selection || query_empty) {
            return if self.step_selection(app, GridStep::Left) {
                KeyEventResult::Handled
            } else {
                KeyEventResult::Ignored
            };
        }
        if key == LogicalKeyboardKey::ARROW_RIGHT && (has_selection || query_empty) {
            return if self.step_selection(app, GridStep::Right) {
                KeyEventResult::Handled
            } else {
                KeyEventResult::Ignored
            };
        }
        if key == LogicalKeyboardKey::ENTER && self.open_selected_or_first(app) {
            return KeyEventResult::Handled;
        }
        if key == LogicalKeyboardKey::ESCAPE {
            if has_selection {
                self.set_state(app, |s| s.selected_index = None);
                return KeyEventResult::Handled;
            }
            if !query_empty {
                if let Some(ctrl) = app.get(self).search_controller.clone() {
                    ctrl.clear(app);
                }
                self.set_state(app, |s| s.query.clear());
                return KeyEventResult::Handled;
            }
            if app.get(self).filter != LauncherFilter::All {
                self.set_state(app, |s| s.filter = LauncherFilter::All);
                return KeyEventResult::Handled;
            }
        }
        KeyEventResult::Ignored
    }
}

impl State for LauncherPageState {
    type Widget = LauncherPage;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let controller = TextEditingController::new(app);
        controller.add_listener(app, Listener::new(move |app| self.on_search_typed(app)));
        let focus = FocusNode::new(app);
        let st = app.get_mut(self);
        st.search_controller = Some(controller);
        st.search_focus = Some(focus);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        let (controller, focus) = {
            let st = app.get_mut(self);
            (st.search_controller.take(), st.search_focus.take())
        };
        if let Some(controller) = controller {
            controller.dispose(app);
        }
        if let Some(focus) = focus {
            focus.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let widget = self.widget(app);
        let model = widget.model.clone();
        let window = widget.window.clone();
        let has_vibrancy = widget.has_vibrancy;
        let inset_traffic_lights = widget.inset_traffic_lights;
        let on_add_wasm = widget.on_add_wasm.clone();
        let on_launch_or_focus = widget.on_launch_or_focus.clone();
        let on_stop = widget.on_stop.clone();
        let on_remove = widget.on_remove.clone();
        let on_dismiss_error = widget.on_dismiss_error.clone();

        let (controller, search_focus, query, mut filter, selected_index, selected_key, grid_cols) = {
            let st = app.get(self);
            (
                st.search_controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
                st.search_focus
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
                st.query.clone(),
                st.filter,
                st.selected_index,
                st.selected_key.clone(),
                st.grid_columns.clone(),
            )
        };

        // If the last running app stops while filtered to Running, fall back gracefully to All.
        if model.running_count == 0 && filter == LauncherFilter::Running {
            filter = LauncherFilter::All;
        }

        let visible_rows = filter_launcher_rows(&model.rows, &query, filter);
        let clamped_selection = selected_index.filter(|&i| i < visible_rows.len());
        let is_filtered = !query.trim().is_empty() || filter != LauncherFilter::All;

        let top_bar = unified_toolbar(
            &model,
            &theme,
            window,
            inset_traffic_lights,
            controller,
            search_focus,
            filter,
            Listener::new(move |app| self.toggle_running_filter(app)),
            Rc::new(move |app, _| {
                self.open_selected_or_first(app);
            }),
            on_add_wasm.clone(),
        );

        let mut body: Vec<WidgetRef> = vec![
            top_bar,
            ColoredBox::new(theme.divider)
                .child(SizedBox::new().height(1.0))
                .into_widget(),
        ];

        if let Some(msg) = &model.error {
            body.push(
                Padding::new(EdgeInsetsGeometry::from_ltrb(20.0, 12.0, 20.0, 0.0))
                    .child(error_banner(msg, &theme, on_dismiss_error))
                    .into_widget(),
            );
        }

        let cols_ref = grid_cols;
        let grid = AppGrid {
            rows: visible_rows,
            compact: false,
            selected_index: clamped_selection,
            selected_key: Some(selected_key),
            is_filtered,
            on_open: on_launch_or_focus,
            on_stop,
            on_remove,
            on_add_wasm: Some(on_add_wasm),
            on_columns_measured: Some(Rc::new(move |cols| cols_ref.set(cols))),
        };
        body.push(Expanded::new(grid).into_widget());

        let surface =
            DecoratedBox::new(BoxDecoration::new().color(theme.window_surface(has_vibrancy)))
                .child(
                    Column::new()
                        .cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .children(body),
                );

        Focus::new(surface)
            .on_key_event(Rc::new(move |app, _node, event| self.handle_key(app, event)))
            .into_widget()
    }
}

#[allow(clippy::too_many_arguments)]
fn unified_toolbar(
    model: &LauncherModel,
    theme: &WaosTheme,
    window: Option<WindowRef>,
    inset_traffic_lights: bool,
    search_controller: waft::TextEditingControllerRef,
    search_focus: waft::FocusNodeRef,
    filter: LauncherFilter,
    on_toggle_running: Listener,
    on_search_submitted: ValueChanged<String>,
    on_add_wasm: Listener,
) -> WidgetRef {
    let left_pad = if inset_traffic_lights {
        MACOS_TRAFFIC_LIGHTS_INSET
    } else {
        20.0
    };

    let count_text = if model.running_count > 0 {
        format!("{} running", model.running_count)
    } else {
        format!(
            "{} {}",
            model.rows.len(),
            if model.rows.len() == 1 { "app" } else { "apps" }
        )
    };

    let title_group = Row::new()
        .main_axis_size(MainAxisSize::Min)
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(8.0)
        .children([
            Text::new("WaOS")
                .style(
                    TextStyle::new()
                        .font_size(14.5)
                        .font_weight(FontWeight::W600)
                        .letter_spacing(-0.1)
                        .color(theme.text_primary),
                )
                .into_widget(),
            Text::new(count_text)
                .style(
                    TextStyle::new()
                        .font_size(12.0)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .into_widget(),
        ])
        .into_widget();

    let mut trailing: Vec<WidgetRef> = Vec::new();

    if model.running_count > 0 {
        let active = filter == LauncherFilter::Running;
        trailing.push(
            RunningFilterChip {
                count: model.running_count,
                active,
                on_tap: on_toggle_running,
            }
            .into_widget(),
        );
    }

    let search = SizedBox::new()
        .width(210.0)
        .height(28.0)
        .child(
            CupertinoSearchTextField::new()
                .controller(search_controller)
                .focus_node(search_focus)
                .autofocus(true)
                .placeholder("Search")
                .style(
                    TextStyle::new()
                        .font_size(13.0)
                        .letter_spacing(0.0)
                        .color(theme.text_primary),
                )
                .placeholder_style(
                    TextStyle::new()
                        .font_size(13.0)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .item_size(14.0)
                .border_radius(BorderRadius::circular(7.0))
                .padding(EdgeInsetsGeometry::from_ltrb(4.0, 5.0, 6.0, 5.0))
                .prefix_insets(EdgeInsetsGeometry::from_ltrb(8.0, 0.0, 2.0, 0.0))
                .suffix_insets(EdgeInsetsGeometry::from_ltrb(0.0, 0.0, 6.0, 0.0))
                .on_submitted(move |app, text| on_search_submitted(app, text)),
        )
        .into_widget();
    trailing.push(search);

    trailing.push(
        ToolbarIconButton {
            icon: CupertinoIcons::add(),
            on_tap: on_add_wasm,
        }
        .into_widget(),
    );

    let drag_window = window.clone();
    let dbl_window = window;
    let drag_spacer = Expanded::new(
        GestureDetector::new()
            .behavior(HitTestBehavior::Opaque)
            .on_pan_start(Rc::new(move |_app, _details| {
                if let Some(w) = &drag_window {
                    w.drag();
                }
            }))
            .on_double_tap(Listener::new(move |_app| {
                if let Some(w) = &dbl_window {
                    match w.title_bar_double_click_action() {
                        TitleBarAction::Maximize => w.set_maximized(!w.is_maximized()),
                        TitleBarAction::Minimize => w.set_minimized(true),
                        TitleBarAction::Nothing | TitleBarAction::Unknown => {}
                    }
                }
            }))
            .child(SizedBox::expand()),
    )
    .into_widget();

    let bar_row = Row::new()
        .main_axis_alignment(MainAxisAlignment::SpaceBetween)
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(10.0)
        .children(
            std::iter::once(title_group)
                .chain(std::iter::once(drag_spacer))
                .chain(trailing)
                .collect::<Vec<_>>(),
        );

    DecoratedBox::new(BoxDecoration::new().color(theme.toolbar_tint))
        .child(
            SizedBox::new()
                .height(UNIFIED_TOOLBAR_HEIGHT)
                .child(
                    Padding::new(EdgeInsetsGeometry::from_ltrb(left_pad, 0.0, 14.0, 0.0))
                        .child(bar_row),
                ),
        )
        .into_widget()
}

/// Subtle native macOS toolbar icon button (hover fill, no loud solid blue pill).
struct ToolbarIconButton {
    icon: waft::IconData,
    on_tap: Listener,
}

impl fmt::Debug for ToolbarIconButton {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolbarIconButton").finish_non_exhaustive()
    }
}

impl StatefulWidget for ToolbarIconButton {
    type State = ToolbarIconButtonState;

    fn create_state(&self) -> ToolbarIconButtonState {
        ToolbarIconButtonState {
            state: StateData::new(),
            hovered: false,
        }
    }
}

struct ToolbarIconButtonState {
    state: StateData<ToolbarIconButton>,
    hovered: bool,
}

impl State for ToolbarIconButtonState {
    type Widget = ToolbarIconButton;
    waft::state_accessors!();

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let hovered = app.get(self).hovered;
        let icon = self.widget(app).icon.clone();
        let on_tap = self.widget(app).on_tap.clone();

        let mut deco = BoxDecoration::new().border_radius(BorderRadius::circular(RADIUS_BUTTON));
        if hovered {
            deco = deco.color(theme.hover_fill);
        }

        MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .on_enter(Rc::new(move |app, _| {
                self.set_state(app, |s| s.hovered = true);
            }))
            .on_exit(Rc::new(move |app, _| {
                self.set_state(app, |s| s.hovered = false);
            }))
            .child(
                GestureDetector::new().on_tap(on_tap).child(
                    DecoratedBox::new(deco).child(
                        SizedBox::new().width(30.0).height(28.0).child(
                            Center::new().child(
                                Icon::new(Some(icon))
                                    .size(18.0)
                                    .color(theme.text_primary),
                            ),
                        ),
                    ),
                ),
            )
            .into_widget()
    }
}

/// Compact macOS-style pill toggle for filtering to currently running apps.
struct RunningFilterChip {
    count: usize,
    active: bool,
    on_tap: Listener,
}

impl fmt::Debug for RunningFilterChip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningFilterChip")
            .field("count", &self.count)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for RunningFilterChip {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let bg = if self.active {
            theme.selection_fill
        } else {
            theme.hover_fill
        };
        let fg = if self.active {
            theme.accent
        } else {
            theme.text_secondary
        };
        let border = if self.active {
            theme.accent
        } else {
            theme.border
        };

        MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .child(
                GestureDetector::new().on_tap(self.on_tap.clone()).child(
                    DecoratedBox::new(
                        BoxDecoration::new()
                            .color(bg)
                            .border_radius(BorderRadius::circular(7.0))
                            .border(Border::all(
                                border,
                                1.0,
                                BorderStyle::Solid,
                                BorderSide::STROKE_ALIGN_INSIDE,
                            )),
                    )
                    .child(
                        Padding::new(EdgeInsetsGeometry::symmetric(4.0, 9.0)).child(
                            Text::new(format!("Running ({})", self.count))
                                .style(
                                    TextStyle::new()
                                        .font_size(12.0)
                                        .font_weight(FontWeight::W500)
                                        .letter_spacing(0.0)
                                        .color(fg),
                                ),
                        ),
                    ),
                ),
            )
            .into_widget()
    }
}

fn error_banner(message: &str, theme: &WaosTheme, on_dismiss: Listener) -> WidgetRef {
    let dismiss = CupertinoButton::new(
        Text::new("Dismiss")
            .style(
                TextStyle::new()
                    .font_size(12.0)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.0)
                    .color(theme.danger),
            )
            .into_widget(),
        Some(on_dismiss),
    )
    .size_style(CupertinoButtonSize::Small)
    .into_widget();

    DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.danger_bg)
            .border_radius(BorderRadius::circular(10.0))
            .border(Border::all(
                theme.danger,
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
                        Text::new(message.to_owned())
                            .style(
                                TextStyle::new()
                                    .font_size(12.5)
                                    .letter_spacing(0.0)
                                    .color(theme.text_primary),
                            )
                            .into_widget(),
                    )
                    .into_widget(),
                    dismiss,
                ]),
        ),
    )
    .into_widget()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use waft::testing::{WidgetTester, find};
    use waft_cupertino::CupertinoApp;

    use super::*;
    use crate::logic::launcher::{AppRowModel, AppRowState};

    fn test_app(page: LauncherPage) -> WidgetRef {
        CupertinoApp::new()
            .debug_show_checked_mode_banner(false)
            .home(page)
            .into_widget()
    }

    #[test]
    fn empty_state_renders_and_add_button_fires_callback() {
        let mut tester = WidgetTester::new();
        let added = Rc::new(Cell::new(0usize));
        let added_cb = added.clone();

        tester.pump_widget(test_app(LauncherPage {
            model: LauncherModel::default(),
            window: None,
            has_vibrancy: false,
            inset_traffic_lights: false,
            on_add_wasm: Listener::new(move |_| added_cb.set(added_cb.get() + 1)),
            on_launch_or_focus: Rc::new(|_, _| {}),
            on_stop: Rc::new(|_, _| {}),
            on_remove: Rc::new(|_, _| {}),
            on_dismiss_error: Listener::new(|_| {}),
        }));

        assert!(
            !find::text("No apps registered yet")
                .evaluate(&tester)
                .is_empty()
        );
        tester.tap(find::text("Add .wasm..."));
        tester.pump();
        assert_eq!(added.get(), 1);
    }

    #[test]
    fn icon_grid_filters_by_running_launches_on_tap_and_dismisses_error() {
        let mut tester = WidgetTester::new();
        let launched: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let dismissed = Rc::new(Cell::new(0usize));

        let l = launched.clone();
        let d = dismissed.clone();
        let model = LauncherModel {
            rows: vec![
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
            ],
            running_count: 1,
            error: Some("failed to compile".to_owned()),
        };

        tester.pump_widget(test_app(LauncherPage {
            model,
            window: None,
            has_vibrancy: false,
            inset_traffic_lights: false,
            on_add_wasm: Listener::new(|_| {}),
            on_launch_or_focus: Rc::new(move |_, id| l.borrow_mut().push(id)),
            on_stop: Rc::new(|_, _| {}),
            on_remove: Rc::new(|_, _| {}),
            on_dismiss_error: Listener::new(move |_| d.set(d.get() + 1)),
        }));

        assert!(!find::text("Zed").evaluate(&tester).is_empty());
        assert!(!find::text("Hummingbird").evaluate(&tester).is_empty());

        // Tapping an icon launches/focuses that app.
        tester.tap(find::text("Hummingbird"));
        tester.pump();
        assert_eq!(*launched.borrow(), vec!["hummingbird".to_owned()]);

        // Clicking Running filter hides stopped apps and keeps running apps.
        tester.tap(find::text("Running (1)"));
        tester.pump();
        assert!(!find::text("Zed").evaluate(&tester).is_empty());
        assert!(find::text("Hummingbird").evaluate(&tester).is_empty());

        // Dismiss error banner.
        tester.tap(find::text("Dismiss"));
        tester.pump();
        assert_eq!(dismissed.get(), 1);
    }
}
