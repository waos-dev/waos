//! Safari-style Tab Deck shell for iOS / Tablet / `--phone` mode.
//!
//! Renders one unified stack:
//! - Home page built on the shared [`AppGrid`] (responsive 4-column iOS home grid on Phone,
//!   multi-column grid on Tablet, with long-press / right-click `CupertinoActionSheet`) and every
//!   open Guest App tab (`ProgramCanvas`, keyed by `ViewId` so GPU layers and IME state persist
//!   across switches).
//! - Bottom Safari bar: compact search pill on Home, floating draggable app capsule on a Tab
//!   (finger-following horizontal swipe with edge rubber-banding to switch tabs/Home, upward pull
//!   or tap to open Overview) paired with clean Cupertino icon controls.
//! - Adaptive Safari Card Overview grid (`CustomScrollView` + `CupertinoScrollbar`, 2 columns on
//!   Phone and 3–4 on Tablet): live-preview continuous-superellipse cards wrapped in native
//!   `Dismissible` swipe-to-close, animated with Apple's iOS cubic curve and unmounted on `on_end`
//!   when closed so live preview layers cost zero idle GPU work.
//! - Overlaid `CupertinoAlertDialog` permission prompt so single-window platforms never spawn a
//!   second OS window.

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use waft::{
    AnimatedOpacity, AnimatedScale, App, BlurStyle, Border, BorderRadius, BorderRadiusGeometry,
    BorderSide, BorderStyle, BoxDecoration, BoxShadow, BuildContext, Center, ClipRSuperellipse,
    Color, Column, CompositionLayerView, CrossAxisAlignment, Curves, CustomScrollView,
    DecoratedBox, DecorationPosition, DismissDirection, Dismissible, EdgeInsets,
    EdgeInsetsGeometry, Entity, Expanded, FontWeight, FrameCallback, GestureDetector, Handle,
    HitTestBehavior, Icon, IgnorePointer, IntoWidget, KeyedSubtree, LayoutBuilder, Listenable,
    Listener, MainAxisAlignment, MouseRegion, Offset, Offstage, Padding, Ref,
    RoundedSuperellipseBorder, Row, SafeArea, SchedulerBinding, ShapeDecoration, SizedBox,
    SliverChildListDelegate, SliverList, SliverPadding, Stack, StackFit, State, StateData,
    StatefulWidget, StatelessWidget, Text, TextAlign, TextEditingController,
    TextEditingControllerLeaf, TextOverflow, TextStyle, Transform, ValueKey, ViewId as WaftViewId,
    WidgetRef,
};
use waft_cupertino::{
    CupertinoButton, CupertinoButtonSize, CupertinoIcons, CupertinoScrollbar,
    CupertinoSearchTextField,
};
use waft_services::SystemMouseCursors;
use waos_cap_permissions::Decision;

use crate::host::{PermissionPromptModel, PromptOverlay, WaftPrompter};
use crate::logic::deck::{
    DECK_BAR_HEIGHT, DeckMode, DeckModel, DeckPage, TabEntry, damp_pill_drag, is_compact_deck,
    overview_columns, resolve_horizontal_swipe, should_open_overview_from_drag,
};
use crate::logic::launcher::{LauncherModel, filter_launcher_rows};
use crate::state::deck::DeckState;
use crate::state::guest_views::{GuestViewHandle, GuestViews};
use crate::state::launcher::LauncherState;
use crate::ui::app_grid::AppGrid;
use crate::ui::permission_dialog::{PermissionDialog, PermissionPresentation};
use crate::ui::program_canvas::ProgramCanvas;
use crate::ui::theme::{RADIUS_CARD, WaosTheme, app_icon_squircle, modal_scrim};

const OVERVIEW_ANIM_DURATION: Duration = Duration::from_millis(220);
const MAX_PILL_PULL_UP: f64 = 52.0;

/// Reactive bridge connecting `LauncherState`, `DeckState`, `GuestViews`, and `PromptOverlay`
/// into the [`DeckView`] widget.
pub struct DeckReader {
    pub launcher: Entity<LauncherState>,
    pub deck: Entity<DeckState>,
    pub guest_views: Entity<GuestViews>,
    pub prompt_overlay: Entity<PromptOverlay>,
    pub prompter: std::sync::Arc<WaftPrompter>,
    pub host_view_id: WaftViewId,
}

impl fmt::Debug for DeckReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeckReader").finish_non_exhaustive()
    }
}

impl StatelessWidget for DeckReader {
    fn build(&self, app: &mut App, _context: BuildContext) -> WidgetRef {
        let launcher_model = self.launcher.read(app).model();
        let (deck_model, search_query) = {
            let d = self.deck.read(app);
            (d.model().clone(), d.search_query().to_owned())
        };
        let tabs: Vec<(TabEntry, Option<GuestViewHandle>)> = deck_model
            .tabs
            .iter()
            .cloned()
            .map(|entry| {
                let handle = self.guest_views.read(app).canvas(entry.view_id);
                (entry, handle)
            })
            .collect();
        let active_prompt = self
            .prompt_overlay
            .read(app)
            .current()
            .map(|(id, m)| (id, m.clone()));

        let add_launcher = self.launcher.clone();
        let host_view_id = self.host_view_id;
        let launch_launcher = self.launcher.clone();
        let stop_launcher = self.launcher.clone();
        let remove_launcher = self.launcher.clone();
        let dismiss_launcher = self.launcher.clone();
        let search_deck = self.deck.clone();
        let select_deck = self.deck.clone();
        let step_deck = self.deck.clone();
        let overview_deck = self.deck.clone();
        let close_overview_deck = self.deck.clone();
        let close_guests = self.guest_views.clone();
        let allow_prompter = self.prompter.clone();
        let deny_prompter = self.prompter.clone();

        DeckView {
            launcher: launcher_model,
            deck: deck_model,
            search_query,
            tabs,
            active_prompt,
            on_add_wasm: Listener::new(move |app| {
                add_launcher.update(app, |s, cx| s.pick_and_add_wasm(Some(host_view_id), cx));
            }),
            on_launch_or_focus: Rc::new(move |app, id| {
                launch_launcher.update(app, |s, cx| s.launch_or_focus(id, cx));
            }),
            on_stop: Rc::new(move |app, id| {
                stop_launcher.update(app, |s, cx| s.stop(&id, cx));
            }),
            on_remove: Rc::new(move |app, id| {
                remove_launcher.update(app, |s, cx| s.remove(&id, cx));
            }),
            on_dismiss_error: Listener::new(move |app| {
                dismiss_launcher.update(app, |s, cx| s.dismiss_error(cx));
            }),
            on_search_changed: Rc::new(move |app, q| {
                search_deck.update(app, |d, cx| d.set_search_query(q, cx));
            }),
            on_select_page: Rc::new(move |app, page| {
                select_deck.update(app, |d, cx| d.select_page(page, cx));
            }),
            on_step_strip: Rc::new(move |app, delta| {
                step_deck.update(app, |d, cx| d.step_strip(delta, cx));
            }),
            on_open_overview: Listener::new(move |app| {
                overview_deck.update(app, |d, cx| d.open_overview(cx));
            }),
            on_close_overview: Listener::new(move |app| {
                close_overview_deck.update(app, |d, cx| d.close_overview(cx));
            }),
            on_close_tab: Rc::new(move |app, view_id| {
                close_guests.update(app, |g, cx| g.close_tab(view_id, cx));
            }),
            on_resolve_prompt: Rc::new(move |app, id, decision| {
                if decision == Decision::Allow {
                    allow_prompter.resolve(id, Decision::Allow, app, None);
                } else {
                    deny_prompter.resolve(id, Decision::Deny, app, None);
                }
            }),
        }
        .into_widget()
    }
}

pub type StringCallback = Rc<dyn Fn(&mut App, String)>;
pub type PageCallback = Rc<dyn Fn(&mut App, DeckPage)>;
pub type StepCallback = Rc<dyn Fn(&mut App, isize)>;
pub type ViewIdCallback = Rc<dyn Fn(&mut App, WaftViewId)>;
pub type PromptDecisionCallback = Rc<dyn Fn(&mut App, u64, Decision)>;

/// Safari-style Deck widget taking view-models and host callbacks.
pub struct DeckView {
    pub launcher: LauncherModel,
    pub deck: DeckModel,
    pub search_query: String,
    pub tabs: Vec<(TabEntry, Option<GuestViewHandle>)>,
    pub active_prompt: Option<(u64, PermissionPromptModel)>,
    pub on_add_wasm: Listener,
    pub on_launch_or_focus: StringCallback,
    pub on_stop: StringCallback,
    pub on_remove: StringCallback,
    pub on_dismiss_error: Listener,
    pub on_search_changed: StringCallback,
    pub on_select_page: PageCallback,
    pub on_step_strip: StepCallback,
    pub on_open_overview: Listener,
    pub on_close_overview: Listener,
    pub on_close_tab: ViewIdCallback,
    pub on_resolve_prompt: PromptDecisionCallback,
}

impl fmt::Debug for DeckView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeckView")
            .field("tabs", &self.deck.tabs.len())
            .field("mode", &self.deck.mode)
            .finish()
    }
}

impl StatefulWidget for DeckView {
    type State = DeckViewState;

    fn create_state(&self) -> DeckViewState {
        let in_overview = self.deck.mode == DeckMode::Overview;
        DeckViewState {
            state: StateData::new(),
            search_controller: None,
            pill_drag_dx: 0.0,
            pill_drag_dy: 0.0,
            overview_mounted: in_overview,
            overview_visible: in_overview,
        }
    }
}

pub struct DeckViewState {
    state: StateData<DeckView>,
    search_controller: Option<Ref<TextEditingController>>,
    pill_drag_dx: f64,
    pill_drag_dy: f64,
    overview_mounted: bool,
    overview_visible: bool,
}

impl DeckViewState {
    fn on_search_typed(self: Handle<Self>, app: &mut App) {
        let next = app
            .get(self)
            .search_controller
            .as_ref()
            .map(|c| c.text_value(app).to_owned())
            .unwrap_or_default();
        if self.widget(app).search_query != next {
            let cb = self.widget(app).on_search_changed.clone();
            cb(app, next);
        }
    }

    fn reset_pill_drag(self: Handle<Self>, app: &mut App) {
        let st = app.get(self);
        if st.pill_drag_dx != 0.0 || st.pill_drag_dy != 0.0 {
            self.set_state(app, |s| {
                s.pill_drag_dx = 0.0;
                s.pill_drag_dy = 0.0;
            });
        }
    }
}

impl State for DeckViewState {
    type Widget = DeckView;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let initial = self.widget(app).search_query.clone();
        let controller = TextEditingController::new(app);
        if !initial.is_empty() {
            controller.set_text(app, initial);
        }
        controller.add_listener(app, Listener::new(move |app| self.on_search_typed(app)));
        app.get_mut(self).search_controller = Some(controller);
    }

    fn did_update_widget(self: Handle<Self>, app: &mut App, old_widget: &DeckView) {
        let new_query = self.widget(app).search_query.clone();
        if let Some(ctrl) = app.get(self).search_controller.clone()
            && ctrl.text_value(app) != new_query
        {
            ctrl.set_text(app, new_query);
        }

        let was_overview = old_widget.deck.mode == DeckMode::Overview;
        let is_overview = self.widget(app).deck.mode == DeckMode::Overview;
        if !was_overview && is_overview {
            let already_mounted = app.get(self).overview_mounted;
            if already_mounted {
                self.set_state(app, |s| {
                    s.overview_visible = true;
                    s.pill_drag_dx = 0.0;
                    s.pill_drag_dy = 0.0;
                });
            } else {
                self.set_state(app, |s| {
                    s.overview_mounted = true;
                    s.overview_visible = false;
                    s.pill_drag_dx = 0.0;
                    s.pill_drag_dy = 0.0;
                });
                SchedulerBinding::add_post_frame_callback(
                    app,
                    FrameCallback::new(move |app, _| {
                        if self.mounted(app) && self.widget(app).deck.mode == DeckMode::Overview {
                            self.set_state(app, |s| s.overview_visible = true);
                        }
                    }),
                    None,
                );
            }
        } else if was_overview && !is_overview {
            self.set_state(app, |s| s.overview_visible = false);
        }
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(controller) = app.get_mut(self).search_controller.take() {
            controller.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let (controller, pill_drag_dx, pill_drag_dy, overview_mounted, overview_visible) = {
            let st = app.get(self);
            (
                st.search_controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
                st.pill_drag_dx,
                st.pill_drag_dy,
                st.overview_mounted,
                st.overview_visible,
            )
        };

        let w = self.widget(app);
        let in_overview = w.deck.mode == DeckMode::Overview;

        let mut layers: Vec<WidgetRef> = Vec::new();
        let page_layer = build_page_layer(
            w,
            &theme,
            self,
            controller,
            pill_drag_dx,
            pill_drag_dy,
            in_overview,
        );
        let pull_scale = 1.0 - ((-pill_drag_dy).clamp(0.0, MAX_PILL_PULL_UP) / 900.0);
        let target_scale = if overview_visible { 0.94 } else { pull_scale };
        layers.push(
            IgnorePointer::new()
                .ignoring(in_overview)
                .child(
                    AnimatedScale::new(target_scale, OVERVIEW_ANIM_DURATION)
                        .curve(Curves::fast_ease_in_to_slow_ease_out())
                        .child(page_layer),
                )
                .into_widget(),
        );

        if overview_mounted {
            let overview = build_overview_layer(w, &theme);
            let animated_overview = IgnorePointer::new()
                .ignoring(!in_overview)
                .child(
                    AnimatedOpacity::new(
                        if overview_visible { 1.0 } else { 0.0 },
                        OVERVIEW_ANIM_DURATION,
                    )
                    .curve(Curves::fast_ease_in_to_slow_ease_out())
                    .on_end(Listener::new(move |app| {
                        if self.mounted(app) && self.widget(app).deck.mode != DeckMode::Overview {
                            self.set_state(app, |s| s.overview_mounted = false);
                        }
                    }))
                    .child(
                        AnimatedScale::new(
                            if overview_visible { 1.0 } else { 0.94 },
                            OVERVIEW_ANIM_DURATION,
                        )
                        .curve(Curves::fast_ease_in_to_slow_ease_out())
                        .child(overview),
                    ),
                )
                .into_widget();
            layers.push(animated_overview);
        }

        if let Some((prompt_id, model)) = &w.active_prompt {
            let prompt_id = *prompt_id;
            let on_allow_cb = w.on_resolve_prompt.clone();
            let on_deny_cb = w.on_resolve_prompt.clone();
            let dialog = PermissionDialog {
                model: model.clone(),
                presentation: PermissionPresentation::ModalOverlay,
                window: None,
                on_allow: Listener::new(move |app| {
                    (on_allow_cb)(app, prompt_id, Decision::Allow);
                }),
                on_deny: Listener::new(move |app| {
                    (on_deny_cb)(app, prompt_id, Decision::Deny);
                }),
            }
            .into_widget();
            layers.push(modal_scrim(&theme, dialog));
        }

        DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
            .child(Stack::new().fit(StackFit::Expand).children(layers))
            .into_widget()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_page_layer(
    w: &DeckView,
    theme: &WaosTheme,
    state_handle: Handle<DeckViewState>,
    search_controller: waft::TextEditingControllerRef,
    pill_drag_dx: f64,
    pill_drag_dy: f64,
    in_overview: bool,
) -> WidgetRef {
    let mut pages: Vec<WidgetRef> = Vec::with_capacity(1 + w.tabs.len());

    let home_active = !in_overview && w.deck.active == DeckPage::Home;
    pages.push(
        KeyedSubtree::new(
            Offstage::new()
                .offstage(!home_active)
                .child(build_home_body(w, theme)),
        )
        .key(ValueKey::new("waos:deck:home").into())
        .into_widget(),
    );

    for (entry, handle) in &w.tabs {
        let is_active = !in_overview && w.deck.active == DeckPage::Tab(entry.view_id);
        let canvas_widget = match handle {
            Some(handle) => ProgramCanvas::new(handle.clone())
                .autofocus(is_active)
                .into_widget(),
            None => SizedBox::new().into_widget(),
        };
        pages.push(
            KeyedSubtree::new(Offstage::new().offstage(!is_active).child(canvas_widget))
                .key(ValueKey::new(entry.view_id.0).into())
                .into_widget(),
        );
    }

    Column::new()
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .children(vec![
            Expanded::new(Stack::new().fit(StackFit::Expand).children(pages)).into_widget(),
            build_bottom_bar(
                w,
                theme,
                state_handle,
                search_controller,
                pill_drag_dx,
                pill_drag_dy,
            ),
        ])
        .into_widget()
}

fn build_home_body(w: &DeckView, theme: &WaosTheme) -> WidgetRef {
    let visible_rows = filter_launcher_rows(&w.launcher.rows, &w.search_query);
    let is_filtered = !w.search_query.trim().is_empty();

    let mut children: Vec<WidgetRef> = vec![build_home_header(w, theme)];

    if let Some(error) = &w.launcher.error {
        children.push(
            Padding::new(EdgeInsetsGeometry::from_ltrb(18.0, 2.0, 18.0, 6.0))
                .child(build_error_banner(error, theme, w.on_dismiss_error.clone()))
                .into_widget(),
        );
    }

    let on_open = w.on_launch_or_focus.clone();
    let on_stop = w.on_stop.clone();
    let on_remove = w.on_remove.clone();
    let on_add_wasm = w.on_add_wasm.clone();

    let grid = LayoutBuilder::new(move |_app, _ctx, constraints| {
        AppGrid {
            rows: visible_rows.clone(),
            compact: is_compact_deck(constraints.max_width),
            selected_index: None,
            selected_key: None,
            is_filtered,
            on_open: on_open.clone(),
            on_stop: on_stop.clone(),
            on_remove: on_remove.clone(),
            on_add_wasm: Some(on_add_wasm.clone()),
            on_columns_measured: None,
        }
        .into_widget()
    });

    children.push(Expanded::new(grid).into_widget());

    SafeArea::new(
        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(children),
    )
    .bottom(false)
    .into_widget()
}

fn build_home_header(w: &DeckView, theme: &WaosTheme) -> WidgetRef {
    let title = Text::new("WaOS")
        .style(
            TextStyle::new()
                .color(theme.text_primary)
                .font_size(22.0)
                .font_weight(FontWeight::W700)
                .letter_spacing(-0.3),
        )
        .into_widget();

    let add_btn = bar_icon_button(CupertinoIcons::add(), 22.0, theme, w.on_add_wasm.clone());

    Padding::new(EdgeInsets::from_ltrb(20.0, 14.0, 12.0, 4.0))
        .child(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children([title, add_btn]),
        )
        .into_widget()
}

fn build_error_banner(error: &str, theme: &WaosTheme, on_dismiss: Listener) -> WidgetRef {
    let dismiss = CupertinoButton::new(
        Text::new("Dismiss")
            .style(
                TextStyle::new()
                    .color(theme.danger)
                    .font_size(12.0)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.0),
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
        Padding::new(EdgeInsets::symmetric(8.0, 12.0)).child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(10.0)
                .children([
                    Expanded::new(
                        Text::new(error)
                            .style(
                                TextStyle::new()
                                    .color(theme.text_primary)
                                    .font_size(12.5)
                                    .letter_spacing(0.0),
                            )
                            .max_lines(2)
                            .overflow(TextOverflow::Ellipsis),
                    )
                    .into_widget(),
                    dismiss,
                ]),
        ),
    )
    .into_widget()
}

fn build_bottom_bar(
    w: &DeckView,
    theme: &WaosTheme,
    state_handle: Handle<DeckViewState>,
    search_controller: waft::TextEditingControllerRef,
    pill_drag_dx: f64,
    pill_drag_dy: f64,
) -> WidgetRef {
    let bar_content = match w.deck.active_tab() {
        None => build_home_bar(w, theme, search_controller),
        Some(tab) => build_tab_bar(w, tab, theme, state_handle, pill_drag_dx, pill_drag_dy),
    };

    DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.surface)
            .border(top_hairline(theme)),
    )
    .child(
        SafeArea::new(
            SizedBox::new()
                .height(DECK_BAR_HEIGHT)
                .child(Padding::new(EdgeInsets::symmetric(10.0, 14.0)).child(bar_content)),
        )
        .top(false),
    )
    .into_widget()
}

fn build_home_bar(
    w: &DeckView,
    theme: &WaosTheme,
    search_controller: waft::TextEditingControllerRef,
) -> WidgetRef {
    let search = Expanded::new(
        SizedBox::new().height(36.0).child(
            CupertinoSearchTextField::new()
                .controller(search_controller)
                .placeholder("Search")
                .style(
                    TextStyle::new()
                        .font_size(14.5)
                        .letter_spacing(0.0)
                        .color(theme.text_primary),
                )
                .placeholder_style(
                    TextStyle::new()
                        .font_size(14.5)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .item_size(16.0)
                .border_radius(BorderRadius::circular(18.0))
                .padding(EdgeInsetsGeometry::from_ltrb(6.0, 7.0, 8.0, 7.0))
                .prefix_insets(EdgeInsetsGeometry::from_ltrb(10.0, 0.0, 2.0, 0.0))
                .suffix_insets(EdgeInsetsGeometry::from_ltrb(0.0, 0.0, 8.0, 0.0)),
        ),
    )
    .into_widget();

    let mut row_items: Vec<WidgetRef> = vec![search];
    if !w.deck.tabs.is_empty() {
        row_items.push(bar_icon_button(
            CupertinoIcons::square_on_square(),
            21.0,
            theme,
            w.on_open_overview.clone(),
        ));
    }

    Row::new()
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(8.0)
        .children(row_items)
        .into_widget()
}

fn build_tab_bar(
    w: &DeckView,
    tab: &TabEntry,
    theme: &WaosTheme,
    state_handle: Handle<DeckViewState>,
    pill_drag_dx: f64,
    pill_drag_dy: f64,
) -> WidgetRef {
    let on_home_cb = w.on_select_page.clone();
    let home_btn = bar_icon_button(
        CupertinoIcons::square_grid_2x2(),
        20.0,
        theme,
        Listener::new(move |app| (on_home_cb)(app, DeckPage::Home)),
    );

    let tabs_btn = bar_icon_button(
        CupertinoIcons::square_on_square(),
        21.0,
        theme,
        w.on_open_overview.clone(),
    );

    let strip_index = w.deck.active_strip_index();
    let at_leading = strip_index == 0;
    let at_trailing = strip_index + 1 >= w.deck.strip_len();

    let step_cb = w.on_step_strip.clone();
    let overview_up = w.on_open_overview.clone();
    let overview_tap = w.on_open_overview.clone();

    let capsule_shadow = BoxShadow::new(
        Color::from_argb(24, 0, 0, 0),
        Offset::new(0.0, 1.5),
        6.0,
        0.0,
        BlurStyle::Normal,
    );

    let capsule = DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.pill_bg)
            .border_radius(BorderRadius::circular(19.0))
            .border(Border::all(
                theme.border,
                0.75,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            ))
            .box_shadow(vec![capsule_shadow]),
    )
    .child(
        SizedBox::new().height(38.0).child(
            Padding::new(EdgeInsets::symmetric(0.0, 14.0)).child(
                Center::new().child(
                    Row::new()
                        .main_axis_size(waft::MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(7.0)
                        .children([
                            app_icon_squircle(tab.display_title(), &tab.app_id, 18.0, false, theme),
                            waft::Flexible::new(
                                Text::new(tab.display_title())
                                    .style(
                                        TextStyle::new()
                                            .color(theme.text_primary)
                                            .font_size(13.5)
                                            .font_weight(FontWeight::W500)
                                            .letter_spacing(0.0),
                                    )
                                    .text_align(TextAlign::Center)
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis),
                            )
                            .into_widget(),
                        ]),
                ),
            ),
        ),
    );

    let translated_capsule =
        Transform::translate(Offset::new(pill_drag_dx, pill_drag_dy)).child(capsule);

    let title_pill = GestureDetector::new()
        .behavior(HitTestBehavior::Opaque)
        .on_tap(overview_tap)
        .on_horizontal_drag_update(Rc::new(move |app, details| {
            let next_raw = app.get(state_handle).pill_drag_dx + details.delta.dx();
            let damped = damp_pill_drag(next_raw, at_leading, at_trailing);
            state_handle.set_state(app, |s| s.pill_drag_dx = damped);
        }))
        .on_horizontal_drag_end(Rc::new(move |app, details| {
            let dx = app.get(state_handle).pill_drag_dx;
            state_handle.reset_pill_drag(app);
            let step = resolve_horizontal_swipe(dx, details.velocity.pixels_per_second.dx());
            if step != 0 {
                (step_cb)(app, step);
            }
        }))
        .on_horizontal_drag_cancel(Listener::new(move |app| {
            state_handle.reset_pill_drag(app);
        }))
        .on_vertical_drag_update(Rc::new(move |app, details| {
            let next = (app.get(state_handle).pill_drag_dy + details.delta.dy())
                .clamp(-MAX_PILL_PULL_UP, 0.0);
            state_handle.set_state(app, |s| s.pill_drag_dy = next);
        }))
        .on_vertical_drag_end(Rc::new(move |app, details| {
            let dy = app.get(state_handle).pill_drag_dy;
            state_handle.reset_pill_drag(app);
            if should_open_overview_from_drag(dy, details.velocity.pixels_per_second.dy()) {
                overview_up.call(app);
            }
        }))
        .on_vertical_drag_cancel(Listener::new(move |app| {
            state_handle.reset_pill_drag(app);
        }))
        .child(translated_capsule);

    Row::new()
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(8.0)
        .children([home_btn, Expanded::new(title_pill).into_widget(), tabs_btn])
        .into_widget()
}

fn build_overview_layer(w: &DeckView, theme: &WaosTheme) -> WidgetRef {
    let tabs = w.tabs.clone();
    let active = w.deck.active;
    let on_select = w.on_select_page.clone();
    let on_close = w.on_close_tab.clone();
    let theme_copy = *theme;

    let grid = LayoutBuilder::new(move |_app, _ctx, constraints| {
        const SIDE_PAD: f64 = 16.0;
        const GAP: f64 = 14.0;
        let usable = (constraints.max_width - SIDE_PAD * 2.0).max(200.0);
        let cols = overview_columns(constraints.max_width);
        let card_width =
            ((usable - GAP * (cols.saturating_sub(1) as f64)) / cols as f64).max(120.0);
        let card_height = (card_width * 1.32).clamp(190.0, 290.0);

        let mut rows: Vec<WidgetRef> = Vec::new();
        for (row_idx, chunk) in tabs.chunks(cols).enumerate() {
            let mut cells: Vec<WidgetRef> = Vec::with_capacity(cols);
            for (entry, handle) in chunk {
                let is_current = active == DeckPage::Tab(entry.view_id);
                cells.push(
                    Expanded::new(build_overview_card(
                        entry,
                        handle.as_ref(),
                        is_current,
                        card_height,
                        &theme_copy,
                        on_select.clone(),
                        on_close.clone(),
                    ))
                    .into_widget(),
                );
            }
            while cells.len() < cols {
                cells.push(Expanded::new(SizedBox::new().into_widget()).into_widget());
            }

            let bottom_pad = if (row_idx + 1) * cols < tabs.len() {
                GAP
            } else {
                0.0
            };
            rows.push(
                Padding::new(EdgeInsetsGeometry::only(0.0, 0.0, bottom_pad, 0.0))
                    .child(
                        Row::new()
                            .cross_axis_alignment(CrossAxisAlignment::Start)
                            .spacing(GAP)
                            .children(cells),
                    )
                    .into_widget(),
            );
        }

        let scroll = CustomScrollView::new().slivers(vec![
            SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
                SIDE_PAD, 18.0, SIDE_PAD, 18.0,
            ))
            .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(rows))))
            .into_widget(),
        ]);
        SafeArea::new(CupertinoScrollbar::new(scroll))
            .bottom(false)
            .into_widget()
    });

    let on_home = w.on_select_page.clone();
    let add_tab_btn = bar_icon_button(
        CupertinoIcons::add(),
        22.0,
        theme,
        Listener::new(move |app| (on_home)(app, DeckPage::Home)),
    );

    let done_btn = CupertinoButton::new(
        Text::new("Done")
            .style(
                TextStyle::new()
                    .color(theme.accent)
                    .font_size(15.0)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.0),
            )
            .into_widget(),
        Some(w.on_close_overview.clone()),
    )
    .padding(EdgeInsets::symmetric(6.0, 8.0));

    let count_label = Text::new(if w.deck.tabs.len() == 1 {
        "1 Tab".to_owned()
    } else {
        format!("{} Tabs", w.deck.tabs.len())
    })
    .style(
        TextStyle::new()
            .color(theme.text_secondary)
            .font_size(13.0)
            .font_weight(FontWeight::W500)
            .letter_spacing(0.0),
    );

    let toolbar = DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.surface)
            .border(top_hairline(theme)),
    )
    .child(
        SafeArea::new(
            SizedBox::new().height(DECK_BAR_HEIGHT).child(
                Padding::new(EdgeInsets::symmetric(10.0, 14.0)).child(
                    Row::new()
                        .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .children([
                            add_tab_btn,
                            count_label.into_widget(),
                            done_btn.into_widget(),
                        ]),
                ),
            ),
        )
        .top(false),
    );

    DecoratedBox::new(BoxDecoration::new().color(theme.overview_bg))
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children([Expanded::new(grid).into_widget(), toolbar.into_widget()]),
        )
        .into_widget()
}

fn build_overview_card(
    entry: &TabEntry,
    handle: Option<&GuestViewHandle>,
    is_current: bool,
    height: f64,
    theme: &WaosTheme,
    on_select: PageCallback,
    on_close: ViewIdCallback,
) -> WidgetRef {
    let view_id = entry.view_id;

    let close_cb = on_close.clone();
    let close_btn = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .behavior(HitTestBehavior::Opaque)
                .on_tap(Listener::new(move |app| (close_cb)(app, view_id)))
                .child(
                    SizedBox::new().width(24.0).height(24.0).child(
                        Center::new().child(
                            Icon::new(Some(CupertinoIcons::xmark_circle_fill()))
                                .size(18.0)
                                .color(theme.text_tertiary),
                        ),
                    ),
                ),
        )
        .into_widget();

    let header = Padding::new(EdgeInsets::from_ltrb(10.0, 6.0, 6.0, 6.0)).child(
        Row::new()
            .cross_axis_alignment(CrossAxisAlignment::Center)
            .spacing(6.0)
            .children([
                app_icon_squircle(entry.display_title(), &entry.app_id, 18.0, false, theme),
                Expanded::new(
                    Text::new(entry.display_title())
                        .style(
                            TextStyle::new()
                                .color(theme.text_primary)
                                .font_size(12.5)
                                .font_weight(FontWeight::W500)
                                .letter_spacing(0.0),
                        )
                        .max_lines(1)
                        .overflow(TextOverflow::Ellipsis),
                )
                .into_widget(),
                close_btn,
            ]),
    );

    let preview_content = match handle {
        Some(h) => IgnorePointer::new()
            .ignoring(true)
            .child(CompositionLayerView::new(h.layer.clone()))
            .into_widget(),
        None => DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
            .child(SizedBox::expand())
            .into_widget(),
    };

    let preview = ClipRSuperellipse::new()
        .border_radius(BorderRadiusGeometry::circular(10.0))
        .child(preview_content);

    let card_corners = BorderRadiusGeometry::circular(RADIUS_CARD);
    let border_side = if is_current {
        BorderSide::new(
            theme.accent,
            2.0,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        )
    } else {
        BorderSide::new(
            theme.border,
            0.75,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        )
    };
    let card_shadow = BoxShadow::new(
        Color::from_argb(30, 0, 0, 0),
        Offset::new(0.0, 4.0),
        12.0,
        0.0,
        BlurStyle::Normal,
    );

    let inner = SizedBox::new().height(height).child(
        DecoratedBox::new(BoxDecoration::new().color(theme.surface)).child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children([
                    header.into_widget(),
                    Expanded::new(
                        Padding::new(EdgeInsets::from_ltrb(6.0, 0.0, 6.0, 6.0)).child(preview),
                    )
                    .into_widget(),
                ]),
        ),
    );

    let clipped = ClipRSuperellipse::new()
        .border_radius(card_corners)
        .child(inner);
    let rimmed = DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
        border_side,
        Some(card_corners),
    )))
    .position(DecorationPosition::Foreground)
    .child(clipped);
    let shadowed = DecoratedBox::new(
        ShapeDecoration::new(RoundedSuperellipseBorder::new(
            BorderSide::NONE,
            Some(card_corners),
        ))
        .shadows(vec![card_shadow]),
    )
    .child(rimmed);

    let tappable = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .on_tap(Listener::new(move |app| {
                    (on_select)(app, DeckPage::Tab(view_id));
                }))
                .child(shadowed),
        );

    Dismissible::new(ValueKey::new(view_id.0).into(), tappable)
        .direction(DismissDirection::Horizontal)
        .resize_duration(None)
        .on_dismissed(move |app, _dir| {
            (on_close)(app, view_id);
        })
        .into_widget()
}

fn bar_icon_button(
    icon: waft::IconData,
    size: f64,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    CupertinoButton::new(
        SizedBox::new()
            .width(36.0)
            .height(36.0)
            .child(Center::new().child(Icon::new(Some(icon)).size(size).color(theme.text_primary)))
            .into_widget(),
        Some(on_tap),
    )
    .padding(EdgeInsets::ZERO)
    .into_widget()
}

fn top_hairline(theme: &WaosTheme) -> Border {
    Border {
        top: BorderSide::new(
            theme.divider,
            1.0,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        ),
        right: BorderSide::NONE,
        bottom: BorderSide::NONE,
        left: BorderSide::NONE,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use waft::testing::{WidgetTester, find};
    use waft::ui::{TargetPlatform, ViewId};
    use waft_cupertino::CupertinoApp;
    use waft_test::{TestPlatform, TestView};

    use super::*;
    use crate::logic::launcher::{AppRowModel, AppRowState};

    fn sample_launcher() -> LauncherModel {
        LauncherModel {
            rows: vec![
                AppRowModel {
                    id: "zed".to_owned(),
                    name: "Zed".to_owned(),
                    source_label: "dist/zed.wasm".to_owned(),
                    state: AppRowState::Running,
                },
                AppRowModel {
                    id: "hummingbird".to_owned(),
                    name: "Hummingbird".to_owned(),
                    source_label: "dist/hummingbird.wasm".to_owned(),
                    state: AppRowState::Stopped,
                },
            ],
            running_count: 1,
            error: None,
        }
    }

    #[test]
    fn deck_home_renders_overlay_prompt_and_routes_allow_decision() {
        let launched: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let launched_cb = launched.clone();
        let resolved: Rc<RefCell<Option<(u64, Decision)>>> = Rc::new(RefCell::new(None));
        let resolved_cb = resolved.clone();

        let mut deck = DeckModel::default();
        deck.open_tab(TabEntry {
            view_id: ViewId(99),
            app_id: "zed".to_owned(),
            title: "Zed".to_owned(),
        });
        deck.select_page(DeckPage::Home);

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::MacOS),
            TestView::new(393.0, 852.0),
        );
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DeckView {
                    launcher: sample_launcher(),
                    deck,
                    search_query: String::new(),
                    tabs: vec![(
                        TabEntry {
                            view_id: ViewId(99),
                            app_id: "zed".to_owned(),
                            title: "Zed".to_owned(),
                        },
                        None,
                    )],
                    active_prompt: Some((
                        7,
                        PermissionPromptModel {
                            requester: "zed".to_owned(),
                            capability: "spawn".to_owned(),
                            reason: Some("Run brush shell".to_owned()),
                        },
                    )),
                    on_add_wasm: Listener::new(|_| {}),
                    on_launch_or_focus: Rc::new(move |_, id| launched_cb.borrow_mut().push(id)),
                    on_stop: Rc::new(|_, _| {}),
                    on_remove: Rc::new(|_, _| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                    on_search_changed: Rc::new(|_, _| {}),
                    on_select_page: Rc::new(|_, _| {}),
                    on_step_strip: Rc::new(|_, _| {}),
                    on_open_overview: Listener::new(|_| {}),
                    on_close_overview: Listener::new(|_| {}),
                    on_close_tab: Rc::new(|_, _| {}),
                    on_resolve_prompt: Rc::new(move |_, id, d| {
                        *resolved_cb.borrow_mut() = Some((id, d));
                    }),
                })
                .into_widget(),
        );
        tester.pump();

        // No redundant counts or status labels on Home.
        assert!(
            find::text("2 apps · 1 running")
                .evaluate(&tester)
                .is_empty()
        );
        assert!(find::text("Running").evaluate(&tester).is_empty());

        assert!(
            !find::text("Allow “zed” access?")
                .evaluate(&tester)
                .is_empty()
        );
        tester.tap(find::text("Allow"));
        tester.pump();
        assert_eq!(*resolved.borrow(), Some((7, Decision::Allow)));
        assert!(launched.borrow().is_empty());
    }

    #[test]
    fn deck_overview_renders_cards_and_routes_done_and_selection() {
        let selected: Rc<RefCell<Option<DeckPage>>> = Rc::new(RefCell::new(None));
        let selected_cb = selected.clone();
        let closed_overview = Rc::new(Cell::new(0usize));
        let closed_overview_cb = closed_overview.clone();

        let mut deck = DeckModel::default();
        deck.open_tab(TabEntry {
            view_id: ViewId(101),
            app_id: "zed".to_owned(),
            title: "Zed Editor".to_owned(),
        });
        deck.open_overview();

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::MacOS),
            TestView::new(393.0, 852.0),
        );
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DeckView {
                    launcher: sample_launcher(),
                    deck,
                    search_query: String::new(),
                    tabs: vec![(
                        TabEntry {
                            view_id: ViewId(101),
                            app_id: "zed".to_owned(),
                            title: "Zed Editor".to_owned(),
                        },
                        None,
                    )],
                    active_prompt: None,
                    on_add_wasm: Listener::new(|_| {}),
                    on_launch_or_focus: Rc::new(|_, _| {}),
                    on_stop: Rc::new(|_, _| {}),
                    on_remove: Rc::new(|_, _| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                    on_search_changed: Rc::new(|_, _| {}),
                    on_select_page: Rc::new(move |_, page| *selected_cb.borrow_mut() = Some(page)),
                    on_step_strip: Rc::new(|_, _| {}),
                    on_open_overview: Listener::new(|_| {}),
                    on_close_overview: Listener::new(move |_| {
                        closed_overview_cb.set(closed_overview_cb.get() + 1);
                    }),
                    on_close_tab: Rc::new(|_, _| {}),
                    on_resolve_prompt: Rc::new(|_, _, _| {}),
                })
                .into_widget(),
        );
        tester.pump();

        assert!(!find::text("1 Tab").evaluate(&tester).is_empty());
        assert!(!find::text("Zed Editor").evaluate(&tester).is_empty());

        // Tapping the overview card (topmost layer) selects that tab.
        tester.tap(find::text("Zed Editor").last());
        tester.pump();
        assert_eq!(*selected.borrow(), Some(DeckPage::Tab(ViewId(101))));

        tester.tap(find::text("Done"));
        tester.pump();
        assert_eq!(closed_overview.get(), 1);
    }
}
