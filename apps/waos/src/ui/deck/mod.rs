//! Safari-style Tab Deck shell for iOS / Tablet / `--phone` mode.
//!
//! Coordinates three focused pieces:
//! - Home page (`AppGrid`) and embedded Guest App tabs (`ProgramCanvas`, keyed by `ViewId`).
//! - [`bottom_bar`]: Safari search pill on Home and finger-following draggable capsule on a Tab.
//! - [`overview`]: Adaptive multi-column Safari Card Overview with `Dismissible` swipe-to-close.

mod bottom_bar;
mod overview;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use waft::{
    AnimatedScale, App, Border, BorderSide, BorderStyle, BoxDecoration, BuildContext, Center,
    Column, CrossAxisAlignment, Curves, DecoratedBox, EdgeInsets, Entity, Expanded, FocusManager,
    FontWeight, FrameCallback, GestureDetector, Handle, HitTestBehavior, Icon, IgnorePointer,
    IntoWidget, KeyedSubtree, LayoutBuilder, Listenable, Listener, MainAxisAlignment, MediaQuery,
    Offstage, Padding, Ref, Row, SafeArea, SchedulerBinding, SizedBox, Stack, StackFit, State,
    StateData, StatefulWidget, StatelessWidget, Text, TextEditingController,
    TextEditingControllerLeaf, TextStyle, UnfocusDisposition, ValueKey, ViewId as WaftViewId,
    WidgetRef,
};
use waft_cupertino::{CupertinoButton, CupertinoIcons};
use waos_cap_permissions::Decision;

use crate::host::{PermissionPromptModel, PromptOverlay, WaftPrompter};
use crate::logic::deck::{DeckMode, DeckModel, DeckPage, TabEntry, is_compact_deck};
use crate::logic::ios_signing::{IosSigningModel, SigningStatus};
use crate::logic::launcher::{LauncherModel, filter_launcher_rows};
use crate::logic::sources::StoreModel;
use crate::state::deck::DeckState;
use crate::state::guest_views::{GuestViewHandle, GuestViews};
use crate::state::ios_signing::IosSigningState;
use crate::state::launcher::LauncherState;
use crate::state::sources::SourcesState;
use crate::ui::components::{
    AlertAction, AlertPresentation, AppGrid, WaosAlert, WaosTheme, error_alert,
};
use crate::ui::guest::ProgramCanvas;
use crate::ui::packages::{PackagesSheet, PackagesSheetPresentation, StoreActions};
use crate::ui::permission_dialog::{PermissionDialog, PermissionPresentation};
use crate::ui::store_actions_for;

use self::bottom_bar::build_bottom_bar;
use self::overview::build_overview_layer;

const OVERVIEW_ANIM_DURATION: Duration = Duration::from_millis(220);
pub(super) const MAX_PILL_PULL_UP: f64 = 52.0;

/// Reactive bridge connecting `LauncherState`, `DeckState`, `GuestViews`, and `PromptOverlay`
/// into the [`DeckView`] widget.
pub struct DeckReader {
    pub launcher: Entity<LauncherState>,
    pub sources: Entity<SourcesState>,
    pub deck: Entity<DeckState>,
    pub guest_views: Entity<GuestViews>,
    pub prompt_overlay: Entity<PromptOverlay>,
    pub ios_signing: Option<Entity<IosSigningState>>,
    pub prompter: Arc<WaftPrompter>,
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
        let store_model = self.sources.read(app).model();
        let store_actions = store_actions_for(&self.sources);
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
        // Only render prompts here when the requesting app doesn't have its own native Task/window
        // (embedded tabs on iOS, or background/CLI processes); apps with their own Android Task
        // render their prompts directly over their own Activity so dialogs never duplicate.
        let active_prompt = self
            .prompt_overlay
            .read(app)
            .current()
            .filter(|(_, m)| {
                !self
                    .guest_views
                    .read(app)
                    .has_native_window_for(&m.requester)
            })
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

        let ios_signing_model = self.ios_signing.as_ref().map(|s| s.read(app).model());
        let ios_signing_actions = match &self.ios_signing {
            Some(entity) => {
                let s_open = entity.clone();
                let s_close = entity.clone();
                let s_import = entity.clone();
                let s_remove = entity.clone();
                IosSigningActions {
                    on_open: Listener::new(move |app| s_open.update(app, |s, cx| s.open_sheet(cx))),
                    on_close: Listener::new(move |app| {
                        s_close.update(app, |s, cx| s.close_sheet(cx));
                    }),
                    on_import_sidestore: Listener::new(move |app| {
                        s_import.update(app, |s, cx| s.request_from_sidestore(cx));
                    }),
                    on_remove: Listener::new(move |app| {
                        s_remove.update(app, |s, cx| s.remove_certificate(cx));
                    }),
                }
            }
            None => IosSigningActions::default(),
        };

        DeckView {
            launcher: launcher_model,
            store: store_model,
            store_actions,
            ios_signing: ios_signing_model,
            ios_signing_actions,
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

/// Callbacks driving the optional iOS Native Execution status sheet.
#[derive(Clone)]
pub struct IosSigningActions {
    pub on_open: Listener,
    pub on_close: Listener,
    pub on_import_sidestore: Listener,
    pub on_remove: Listener,
}

impl Default for IosSigningActions {
    fn default() -> Self {
        Self {
            on_open: Listener::new(|_| {}),
            on_close: Listener::new(|_| {}),
            on_import_sidestore: Listener::new(|_| {}),
            on_remove: Listener::new(|_| {}),
        }
    }
}

/// Safari-style Deck widget taking view-models and host callbacks.
pub struct DeckView {
    pub launcher: LauncherModel,
    pub store: StoreModel,
    pub store_actions: StoreActions,
    pub ios_signing: Option<IosSigningModel>,
    pub ios_signing_actions: IosSigningActions,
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
            overview_visible: in_overview,
        }
    }
}

pub struct DeckViewState {
    state: StateData<DeckView>,
    search_controller: Option<Ref<TextEditingController>>,
    pub(super) pill_drag_dx: f64,
    pub(super) pill_drag_dy: f64,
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

    pub(super) fn reset_pill_drag(self: Handle<Self>, app: &mut App) {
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
            self.set_state(app, |s| {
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
        let keyboard_bottom = MediaQuery::maybe_view_insets_of(app, context)
            .map_or(0.0, |insets| insets.bottom)
            .max(0.0);
        let (controller, pill_drag_dx, pill_drag_dy, overview_visible) = {
            let st = app.get(self);
            (
                st.search_controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
                st.pill_drag_dx,
                st.pill_drag_dy,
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
            keyboard_bottom,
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

        if in_overview {
            let overview = build_overview_layer(w, &theme);
            let animated_overview = AnimatedScale::new(
                if overview_visible { 1.0 } else { 0.94 },
                OVERVIEW_ANIM_DURATION,
            )
            .curve(Curves::fast_ease_in_to_slow_ease_out())
            .child(overview)
            .into_widget();
            layers.push(animated_overview);
        }

        if w.store.open {
            let close_on_open = w.store_actions.on_close.clone();
            let launch_cb = w.on_launch_or_focus.clone();
            layers.push(
                PackagesSheet {
                    model: w.store.clone(),
                    presentation: PackagesSheetPresentation::MobileFullScreen,
                    on_close: w.store_actions.on_close.clone(),
                    on_refresh: w.store_actions.on_refresh.clone(),
                    on_add_source: w.store_actions.on_add_source.clone(),
                    on_remove_source: w.store_actions.on_remove_source.clone(),
                    on_install: w.store_actions.on_install.clone(),
                    on_uninstall: w.store_actions.on_uninstall.clone(),
                    on_open_app: Rc::new(move |app, id| {
                        close_on_open.call(app);
                        (launch_cb)(app, id);
                    }),
                    on_dismiss_error: w.store_actions.on_dismiss_error.clone(),
                }
                .into_widget(),
            );
        }

        if let Some((prompt_id, model)) = &w.active_prompt {
            let prompt_id = *prompt_id;
            let on_allow_cb = w.on_resolve_prompt.clone();
            let on_deny_cb = w.on_resolve_prompt.clone();
            let icon_bytes = icon_for_app(&w.launcher, &model.requester);
            layers.push(
                PermissionDialog {
                    model: model.clone(),
                    icon_bytes,
                    presentation: PermissionPresentation::ModalOverlay,
                    window: None,
                    on_allow: Listener::new(move |app| {
                        (on_allow_cb)(app, prompt_id, Decision::Allow);
                    }),
                    on_deny: Listener::new(move |app| {
                        (on_deny_cb)(app, prompt_id, Decision::Deny);
                    }),
                }
                .into_widget(),
            );
        } else if let Some(signing) = w.ios_signing.as_ref().filter(|s| s.sheet_open) {
            layers.push(build_ios_signing_dialog(signing, &w.ios_signing_actions));
        } else if let Some(error) = &w.launcher.error {
            layers.push(error_alert(
                error,
                None,
                AlertPresentation::MobileModal,
                &theme,
                w.on_dismiss_error.clone(),
            ));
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
    keyboard_bottom: f64,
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
            Expanded::new(
                SafeArea::new(Stack::new().fit(StackFit::Expand).children(pages)).bottom(false),
            )
            .into_widget(),
            build_bottom_bar(
                w,
                theme,
                state_handle,
                search_controller,
                pill_drag_dx,
                pill_drag_dy,
                keyboard_bottom,
            ),
        ])
        .into_widget()
}

fn build_home_body(w: &DeckView, theme: &WaosTheme) -> WidgetRef {
    let visible_rows = filter_launcher_rows(&w.launcher.rows, &w.search_query);
    let is_filtered = !w.search_query.trim().is_empty();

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

    GestureDetector::new()
        .behavior(HitTestBehavior::Translucent)
        .on_tap(Listener::new(dismiss_keyboard))
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children([
                    build_home_header(w, theme),
                    Expanded::new(grid).into_widget(),
                ]),
        )
        .into_widget()
}

fn dismiss_keyboard(app: &mut App) {
    if let Some(focus) = FocusManager::instance(app).primary_focus(app) {
        focus.unfocus(app, UnfocusDisposition::Scope);
    }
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

    let packages_btn = bar_icon_button(
        CupertinoIcons::cube_box(),
        21.0,
        theme,
        w.store_actions.on_open.clone(),
    );
    let add_btn = bar_icon_button(CupertinoIcons::add(), 22.0, theme, w.on_add_wasm.clone());
    let mut actions = Vec::with_capacity(3);
    if let Some(signing) = &w.ios_signing {
        let (icon, color) = if signing.is_ready() {
            (CupertinoIcons::bolt_fill(), theme.accent)
        } else {
            (CupertinoIcons::bolt(), theme.text_primary)
        };
        actions.push(bar_tinted_icon_button(
            icon,
            20.0,
            color,
            w.ios_signing_actions.on_open.clone(),
        ));
    }
    actions.push(packages_btn);
    actions.push(add_btn);

    Padding::new(EdgeInsets::from_ltrb(20.0, 14.0, 12.0, 4.0))
        .child(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children([
                    title,
                    Row::new()
                        .main_axis_size(waft::MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(2.0)
                        .children(actions)
                        .into_widget(),
                ]),
        )
        .into_widget()
}

fn build_ios_signing_dialog(signing: &IosSigningModel, actions: &IosSigningActions) -> WidgetRef {
    let close = actions.on_close.clone();
    let import = actions.on_import_sidestore.clone();
    let remove = actions.on_remove.clone();
    match &signing.status {
        SigningStatus::NotConfigured => WaosAlert {
            icon: None,
            title: "Native Execution".to_owned(),
            badge: None,
            message: "Import your Apple signing certificate from SideStore to compile and run apps at native speed on this device without JIT.".to_owned(),
            detail: None,
            actions: vec![
                AlertAction {
                    label: "Not Now".to_owned(),
                    primary: false,
                    on_tap: close.clone(),
                },
                AlertAction {
                    label: "Import from SideStore".to_owned(),
                    primary: true,
                    on_tap: import.clone(),
                },
            ],
            presentation: AlertPresentation::MobileModal,
            on_confirm: Some(import),
            on_cancel: Some(close),
        }
        .into_widget(),
        SigningStatus::Ready(info) => WaosAlert {
            icon: None,
            title: "Native Execution Active".to_owned(),
            badge: info.team_id.as_ref().map(|team| format!("Team {team}")),
            message: format!(
                "Signed with {}. Newly opened apps run natively via signed dylibs.",
                info.subject
            ),
            detail: None,
            actions: vec![
                AlertAction {
                    label: "Remove".to_owned(),
                    primary: false,
                    on_tap: remove,
                },
                AlertAction {
                    label: "Re-import".to_owned(),
                    primary: false,
                    on_tap: import,
                },
                AlertAction {
                    label: "Done".to_owned(),
                    primary: true,
                    on_tap: close.clone(),
                },
            ],
            presentation: AlertPresentation::MobileModal,
            on_confirm: Some(close.clone()),
            on_cancel: Some(close),
        }
        .into_widget(),
        SigningStatus::Error(err) => WaosAlert {
            icon: None,
            title: "Certificate Import Failed".to_owned(),
            badge: None,
            message: err.clone(),
            detail: None,
            actions: vec![
                AlertAction {
                    label: "Close".to_owned(),
                    primary: false,
                    on_tap: close.clone(),
                },
                AlertAction {
                    label: "Try Again".to_owned(),
                    primary: true,
                    on_tap: import.clone(),
                },
            ],
            presentation: AlertPresentation::MobileModal,
            on_confirm: Some(import),
            on_cancel: Some(close),
        }
        .into_widget(),
    }
}

pub(super) fn icon_for_app(launcher: &LauncherModel, app_id: &str) -> Option<Arc<[u8]>> {
    launcher
        .rows
        .iter()
        .find(|row| row.id == app_id)
        .and_then(|row| row.icon_bytes.clone())
}

pub(super) fn bar_icon_button(
    icon: waft::IconData,
    size: f64,
    theme: &WaosTheme,
    on_tap: Listener,
) -> WidgetRef {
    bar_tinted_icon_button(icon, size, theme.text_primary, on_tap)
}

fn bar_tinted_icon_button(
    icon: waft::IconData,
    size: f64,
    color: waft::Color,
    on_tap: Listener,
) -> WidgetRef {
    CupertinoButton::new(
        SizedBox::new()
            .width(36.0)
            .height(36.0)
            .child(Center::new().child(Icon::new(Some(icon)).size(size).color(color)))
            .into_widget(),
        Some(on_tap),
    )
    .padding(EdgeInsets::ZERO)
    .into_widget()
}

pub(super) fn top_hairline(theme: &WaosTheme) -> Border {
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
                    version: None,
                    description: None,
                    icon_bytes: None,
                    source_label: "dist/zed.wasm".to_owned(),
                    state: AppRowState::Running,
                },
                AppRowModel {
                    id: "hummingbird".to_owned(),
                    name: "Hummingbird".to_owned(),
                    version: None,
                    description: None,
                    icon_bytes: None,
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
                    store: StoreModel::default(),
                    store_actions: StoreActions::default(),
                    ios_signing: None,
                    ios_signing_actions: IosSigningActions::default(),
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
                    store: StoreModel::default(),
                    store_actions: StoreActions::default(),
                    ios_signing: None,
                    ios_signing_actions: IosSigningActions::default(),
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

    #[test]
    fn home_search_bar_lifts_with_keyboard_insets_and_unfocuses_on_blank_tap() {
        use waft::primary_focus;
        use waft::testing::TestPointer;
        use waft_cupertino::CupertinoSearchTextField;
        use waft_embedder::ViewPadding;

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::IOS),
            TestView::new(393.0, 852.0),
        );
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DeckView {
                    launcher: sample_launcher(),
                    store: StoreModel::default(),
                    store_actions: StoreActions::default(),
                    ios_signing: None,
                    ios_signing_actions: IosSigningActions::default(),
                    deck: DeckModel::default(),
                    search_query: String::new(),
                    tabs: Vec::new(),
                    active_prompt: None,
                    on_add_wasm: Listener::new(|_| {}),
                    on_launch_or_focus: Rc::new(|_, _| {}),
                    on_stop: Rc::new(|_, _| {}),
                    on_remove: Rc::new(|_, _| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                    on_search_changed: Rc::new(|_, _| {}),
                    on_select_page: Rc::new(|_, _| {}),
                    on_step_strip: Rc::new(|_, _| {}),
                    on_open_overview: Listener::new(|_| {}),
                    on_close_overview: Listener::new(|_| {}),
                    on_close_tab: Rc::new(|_, _| {}),
                    on_resolve_prompt: Rc::new(|_, _, _| {}),
                })
                .into_widget(),
        );
        tester.pump();

        let search = find::by_type::<CupertinoSearchTextField>();
        let rest_y = tester.get_center(search.clone()).dy();

        // Focusing the search field sets primary focus; showing the keyboard lifts the search bar.
        tester.tap(search.clone());
        tester.pump();
        let search_focus = primary_focus(&mut tester.cell.borrow_mut())
            .expect("tapping search field should focus it");

        tester.view().set_view_insets(ViewPadding {
            top: 0.0,
            right: 0.0,
            bottom: 300.0,
            left: 0.0,
        });
        tester.pump();
        assert_eq!(
            primary_focus(&mut tester.cell.borrow_mut()),
            Some(search_focus),
            "lifting the search bar for keyboard insets must keep focus on the search field"
        );
        let lifted_y = tester.get_center(search).dy();
        assert!(
            (rest_y - lifted_y - 300.0).abs() < 1.0,
            "expected search bar to lift by 300px (rest={rest_y}, lifted={lifted_y})"
        );

        // Tapping empty space on Home dismisses focus from the search field (closing the keyboard).
        tester.tap_at(waft::Offset::new(340.0, 420.0), TestPointer::touch(1));
        tester.pump();
        assert_ne!(
            primary_focus(&mut tester.cell.borrow_mut()),
            Some(search_focus),
            "tapping blank space on Home should unfocus the search field"
        );
    }

    #[test]
    fn overview_scales_tab_composition_layer_instead_of_cropping() {
        use std::sync::Mutex;
        use std::sync::atomic::AtomicBool;
        use waft_embedder::{slices, test_support::idle_layer};
        use waos_cap_clocks::HostClock;
        use waos_cap_views::ViewMetrics;

        use crate::host::EventClock;

        let tab_id = WaftViewId(99);
        let (events_tx, _events_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ti_tx, ti_rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = GuestViewHandle {
            view_id: tab_id,
            layer: idle_layer(),
            cursor: waft_services::SystemMouseCursors::BASIC,
            events_tx,
            events_taken: Arc::new(AtomicBool::new(true)),
            metrics: Arc::new(Mutex::new(ViewMetrics {
                width: 1179,
                height: 2262,
                scale: 3.0,
                ..ViewMetrics::default()
            })),
            text_input_rx: Arc::new(Mutex::new(Some(ti_rx))),
            clock: Arc::new(HostClock::new()),
            pointer_clock: Arc::new(EventClock::new()),
            key_clock: Arc::new(EventClock::new()),
        };
        let entry = TabEntry {
            view_id: tab_id,
            app_id: "waos.app/cupertino-gallery".to_owned(),
            title: "Cupertino Gallery".to_owned(),
        };
        let mut deck = DeckModel::default();
        deck.open_tab(entry.clone());
        deck.open_overview();

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::IOS),
            TestView::new(393.0, 852.0),
        );
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DeckView {
                    launcher: sample_launcher(),
                    store: StoreModel::default(),
                    store_actions: StoreActions::default(),
                    ios_signing: None,
                    ios_signing_actions: IosSigningActions::default(),
                    deck,
                    search_query: String::new(),
                    tabs: vec![(entry, Some(handle))],
                    active_prompt: None,
                    on_add_wasm: Listener::new(|_| {}),
                    on_launch_or_focus: Rc::new(|_, _| {}),
                    on_stop: Rc::new(|_, _| {}),
                    on_remove: Rc::new(|_, _| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                    on_search_changed: Rc::new(|_, _| {}),
                    on_select_page: Rc::new(|_, _| {}),
                    on_step_strip: Rc::new(|_, _| {}),
                    on_open_overview: Listener::new(|_| {}),
                    on_close_overview: Listener::new(|_| {}),
                    on_close_tab: Rc::new(|_, _| {}),
                    on_resolve_prompt: Rc::new(|_, _, _| {}),
                })
                .into_widget(),
        );
        tester.pump();

        let scene = tester.view().last_scene().expect("overview renders scene");
        let s = slices(&scene, |_| None);
        let placements: Vec<_> = s.composition_layers().map(|(_, p)| p.clone()).collect();
        assert_eq!(placements.len(), 1, "overview should place the tab layer");
        let p = &placements[0];
        // The composition layer itself is laid out at the full logical page size (393x754)
        // and scaled down uniformly via `FittedBox`'s transform so the full screen width fits
        // inside the card rather than cropping at 1:1.
        assert!(
            (p.rect.width() - 393.0).abs() < 1.0,
            "expected full logical page width 393, got {}",
            p.rect.width()
        );
        let m = p.transform().to_flutter_array();
        assert!(
            m[0] > 0.25 && m[0] < 0.65 && (m[0] - m[5]).abs() < 1e-4,
            "expected uniform downscale transform in overview card, got sx={} sy={}",
            m[0],
            m[5]
        );
    }

    #[test]
    fn ios_signing_dialog_shows_status_and_routes_sidestore_import() {
        use crate::logic::ios_signing::SigningCertInfo;

        let imports = Rc::new(Cell::new(0usize));
        let imports_cb = imports.clone();
        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::IOS),
            TestView::new(393.0, 852.0),
        );
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DeckView {
                    launcher: sample_launcher(),
                    store: StoreModel::default(),
                    store_actions: StoreActions::default(),
                    ios_signing: Some(IosSigningModel {
                        status: SigningStatus::NotConfigured,
                        sheet_open: true,
                    }),
                    ios_signing_actions: IosSigningActions {
                        on_import_sidestore: Listener::new(move |_| {
                            imports_cb.set(imports_cb.get() + 1);
                        }),
                        ..IosSigningActions::default()
                    },
                    deck: DeckModel::default(),
                    search_query: String::new(),
                    tabs: Vec::new(),
                    active_prompt: None,
                    on_add_wasm: Listener::new(|_| {}),
                    on_launch_or_focus: Rc::new(|_, _| {}),
                    on_stop: Rc::new(|_, _| {}),
                    on_remove: Rc::new(|_, _| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                    on_search_changed: Rc::new(|_, _| {}),
                    on_select_page: Rc::new(|_, _| {}),
                    on_step_strip: Rc::new(|_, _| {}),
                    on_open_overview: Listener::new(|_| {}),
                    on_close_overview: Listener::new(|_| {}),
                    on_close_tab: Rc::new(|_, _| {}),
                    on_resolve_prompt: Rc::new(|_, _, _| {}),
                })
                .into_widget(),
        );
        tester.pump();

        assert!(!find::text("Native Execution").evaluate(&tester).is_empty());
        tester.tap(find::text("Import from SideStore"));
        tester.pump();
        assert_eq!(imports.get(), 1);

        // Ready state surfaces team badge and certificate subject.
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(DeckView {
                    launcher: sample_launcher(),
                    store: StoreModel::default(),
                    store_actions: StoreActions::default(),
                    ios_signing: Some(IosSigningModel {
                        status: SigningStatus::Ready(SigningCertInfo {
                            subject: "Apple Development: Alice".to_owned(),
                            team_id: Some("ABCDE12345".to_owned()),
                            fingerprint: 42,
                        }),
                        sheet_open: true,
                    }),
                    ios_signing_actions: IosSigningActions::default(),
                    deck: DeckModel::default(),
                    search_query: String::new(),
                    tabs: Vec::new(),
                    active_prompt: None,
                    on_add_wasm: Listener::new(|_| {}),
                    on_launch_or_focus: Rc::new(|_, _| {}),
                    on_stop: Rc::new(|_, _| {}),
                    on_remove: Rc::new(|_, _| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                    on_search_changed: Rc::new(|_, _| {}),
                    on_select_page: Rc::new(|_, _| {}),
                    on_step_strip: Rc::new(|_, _| {}),
                    on_open_overview: Listener::new(|_| {}),
                    on_close_overview: Listener::new(|_| {}),
                    on_close_tab: Rc::new(|_, _| {}),
                    on_resolve_prompt: Rc::new(|_, _, _| {}),
                })
                .into_widget(),
        );
        tester.pump();
        assert!(
            !find::text("Native Execution Active")
                .evaluate(&tester)
                .is_empty()
        );
        assert!(!find::text("Team ABCDE12345").evaluate(&tester).is_empty());
    }
}
