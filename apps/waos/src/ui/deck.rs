//! Safari-style Tab Deck shell for iOS / `--phone` mode.
//!
//! Renders one unified stack:
//! - Home page (WaOS app icon grid + `+ Add` + live search filtering) and every open Guest App tab
//!   (`ProgramCanvas`, keyed by `ViewId` so GPU layers and IME state persist across switches).
//! - Bottom Safari pill bar: search pill on Home, draggable app title pill on a Tab (swipe
//!   horizontally to switch tabs/Home, drag upward or tap Tabs count to open Overview).
//! - Safari Card Overview grid: live-preview rounded cards of open tabs, tap to enter, `×` or
//!   horizontal swipe to close.
//! - Overlaid permission prompt modal so single-window platforms never spawn a second OS window.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, Border, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration,
    BuildContext, ClipRRect, Column, CompositionLayerView, CrossAxisAlignment, DecoratedBox,
    EdgeInsets, Entity, Expanded, FontWeight, GestureDetector, IgnorePointer, IntoWidget,
    KeyedSubtree, Listener, MainAxisAlignment, MainAxisSize, Offstage, Padding, Row,
    SingleChildScrollView, SizedBox, Stack, StackFit, StatelessWidget, Text, TextAlign,
    TextOverflow, TextStyle, ValueKey, ViewId as WaftViewId, WidgetRef, Wrap,
};
use waft_cupertino::{CupertinoButton, CupertinoSearchTextField};
use waos_cap_permissions::Decision;

use crate::host::{PermissionPromptModel, PromptOverlay, WaftPrompter};
use crate::logic::deck::{DECK_BAR_HEIGHT, DeckMode, DeckModel, DeckPage, TabEntry, filter_apps};
use crate::logic::launcher::{AppRowModel, AppRowState, LauncherModel};
use crate::state::deck::DeckState;
use crate::state::guest_views::{GuestViewHandle, GuestViews};
use crate::state::launcher::LauncherState;
use crate::ui::permission_dialog::PermissionDialog;
use crate::ui::program_canvas::ProgramCanvas;
use crate::ui::theme::{
    RADIUS_CARD, RADIUS_PILL, WaosTheme, app_icon_squircle, card_box, modal_scrim, pill_badge,
};

const SWIPE_VELOCITY_THRESHOLD: f64 = 180.0;

/// Reactive bridge connecting `LauncherState`, `DeckState`, `GuestViews`, and `PromptOverlay`
/// into the pure [`DeckView`] widget.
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

/// Pure Safari-style Deck widget taking view-models and callbacks.
pub struct DeckView {
    pub launcher: LauncherModel,
    pub deck: DeckModel,
    pub search_query: String,
    pub tabs: Vec<(TabEntry, Option<GuestViewHandle>)>,
    pub active_prompt: Option<(u64, PermissionPromptModel)>,
    pub on_add_wasm: Listener,
    pub on_launch_or_focus: StringCallback,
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

impl StatelessWidget for DeckView {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::dark();
        let in_overview = self.deck.mode == DeckMode::Overview;

        let mut layers: Vec<WidgetRef> = Vec::new();
        layers.push(self.build_page_layer(&theme, in_overview));

        if in_overview {
            layers.push(self.build_overview_layer(&theme));
        }

        if let Some((prompt_id, model)) = &self.active_prompt {
            let prompt_id = *prompt_id;
            let on_allow_cb = self.on_resolve_prompt.clone();
            let on_deny_cb = self.on_resolve_prompt.clone();
            let dialog = card_box(
                &theme,
                RADIUS_CARD,
                false,
                SizedBox::new()
                    .width(340.0)
                    .height(220.0)
                    .child(
                        PermissionDialog {
                            model: model.clone(),
                            on_allow: Listener::new(move |app| {
                                (on_allow_cb)(app, prompt_id, Decision::Allow);
                            }),
                            on_deny: Listener::new(move |app| {
                                (on_deny_cb)(app, prompt_id, Decision::Deny);
                            }),
                        }
                        .into_widget(),
                    )
                    .into_widget(),
            );
            layers.push(modal_scrim(&theme, dialog));
        }

        DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
            .child(Stack::new().fit(StackFit::Expand).children(layers))
            .into_widget()
    }
}

impl DeckView {
    fn build_page_layer(&self, theme: &WaosTheme, in_overview: bool) -> WidgetRef {
        let mut pages: Vec<WidgetRef> = Vec::with_capacity(1 + self.tabs.len());

        let home_active = !in_overview && self.deck.active == DeckPage::Home;
        pages.push(
            KeyedSubtree::new(
                Offstage::new()
                    .offstage(!home_active)
                    .child(self.build_home_body(theme)),
            )
            .key(ValueKey::new("waos:deck:home").into())
            .into_widget(),
        );

        for (entry, handle) in &self.tabs {
            let is_active = !in_overview && self.deck.active == DeckPage::Tab(entry.view_id);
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
                self.build_bottom_bar(theme),
            ])
            .into_widget()
    }

    fn build_home_body(&self, theme: &WaosTheme) -> WidgetRef {
        let filtered = filter_apps(&self.launcher.rows, &self.search_query);
        let mut children: Vec<WidgetRef> = vec![self.build_home_header(theme)];

        if let Some(error) = &self.launcher.error {
            children.push(self.build_error_banner(error, theme));
        }

        if filtered.is_empty() {
            children.push(Expanded::new(self.build_empty_home(theme)).into_widget());
        } else {
            let tiles: Vec<WidgetRef> = filtered
                .into_iter()
                .map(|app| self.build_app_tile(app, theme))
                .collect();
            let grid = SingleChildScrollView::new()
                .padding(EdgeInsets::from_ltrb(20.0, 12.0, 20.0, 20.0))
                .child(Wrap::new().spacing(16.0).run_spacing(20.0).children(tiles));
            children.push(Expanded::new(grid).into_widget());
        }

        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(children)
            .into_widget()
    }

    fn build_home_header(&self, theme: &WaosTheme) -> WidgetRef {
        let subtitle = if self.launcher.running_count == 0 {
            format!("{} apps", self.launcher.rows.len())
        } else {
            format!(
                "{} apps · {} running",
                self.launcher.rows.len(),
                self.launcher.running_count
            )
        };

        let title_col = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Start)
            .main_axis_size(MainAxisSize::Min)
            .children(vec![
                Text::new("WaOS")
                    .style(
                        TextStyle::new()
                            .color(theme.text_primary)
                            .font_size(24.0)
                            .font_weight(FontWeight::BOLD),
                    )
                    .into_widget(),
                SizedBox::new().height(2.0).into_widget(),
                Text::new(subtitle)
                    .style(TextStyle::new().color(theme.text_secondary).font_size(12.0))
                    .into_widget(),
            ]);

        let add_btn = CupertinoButton::new(
            pill_badge("+ Add", true, theme),
            Some(self.on_add_wasm.clone()),
        )
        .padding(EdgeInsets::ZERO);

        Padding::new(EdgeInsets::from_ltrb(20.0, 18.0, 20.0, 8.0))
            .child(
                Row::new()
                    .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .children(vec![title_col.into_widget(), add_btn.into_widget()]),
            )
            .into_widget()
    }

    fn build_error_banner(&self, error: &str, theme: &WaosTheme) -> WidgetRef {
        Padding::new(EdgeInsets::from_ltrb(20.0, 4.0, 20.0, 8.0))
            .child(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(theme.danger_bg)
                        .border_radius(BorderRadius::circular(12.0))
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
                            .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                            .children(vec![
                                Expanded::new(
                                    Text::new(error)
                                        .style(
                                            TextStyle::new()
                                                .color(theme.text_primary)
                                                .font_size(12.0),
                                        )
                                        .max_lines(2)
                                        .overflow(TextOverflow::Ellipsis),
                                )
                                .into_widget(),
                                CupertinoButton::new(
                                    Text::new("Dismiss")
                                        .style(
                                            TextStyle::new()
                                                .color(theme.danger)
                                                .font_size(12.0)
                                                .font_weight(FontWeight::W500),
                                        )
                                        .into_widget(),
                                    Some(self.on_dismiss_error.clone()),
                                )
                                .padding(EdgeInsets::symmetric(2.0, 6.0))
                                .into_widget(),
                            ]),
                    ),
                ),
            )
            .into_widget()
    }

    fn build_empty_home(&self, theme: &WaosTheme) -> WidgetRef {
        let message = if self.search_query.trim().is_empty() {
            "Tap + Add to register a .wasm app"
        } else {
            "No matching apps"
        };
        waft::Center::new()
            .child(
                Text::new(message)
                    .style(TextStyle::new().color(theme.text_secondary).font_size(14.0)),
            )
            .into_widget()
    }

    fn build_app_tile(&self, app: &AppRowModel, theme: &WaosTheme) -> WidgetRef {
        let running = app.state == AppRowState::Running;
        let on_launch = self.on_launch_or_focus.clone();
        let app_id = app.id.clone();

        let icon = app_icon_squircle(&app.name, &app.id, 60.0, running, theme);
        let label = Text::new(app.name.clone())
            .style(TextStyle::new().color(theme.text_primary).font_size(12.0))
            .text_align(TextAlign::Center)
            .max_lines(1)
            .overflow(TextOverflow::Ellipsis);

        GestureDetector::new()
            .on_tap(Listener::new(move |a| (on_launch)(a, app_id.clone())))
            .child(
                SizedBox::new().width(76.0).child(
                    Column::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .children(vec![
                            icon,
                            SizedBox::new().height(6.0).into_widget(),
                            label.into_widget(),
                        ]),
                ),
            )
            .into_widget()
    }

    fn build_bottom_bar(&self, theme: &WaosTheme) -> WidgetRef {
        let bar_content = match self.deck.active_tab() {
            None => self.build_home_bar(theme),
            Some(tab) => self.build_tab_bar(tab, theme),
        };

        DecoratedBox::new(
            BoxDecoration::new()
                .color(theme.surface)
                .border(top_hairline(theme)),
        )
        .child(
            SizedBox::new()
                .height(DECK_BAR_HEIGHT)
                .child(Padding::new(EdgeInsets::symmetric(10.0, 14.0)).child(bar_content)),
        )
        .into_widget()
    }

    fn build_home_bar(&self, theme: &WaosTheme) -> WidgetRef {
        let on_search = self.on_search_changed.clone();
        let mut row_items: Vec<WidgetRef> = vec![
            Expanded::new(
                CupertinoSearchTextField::new()
                    .placeholder("Search apps…")
                    .border_radius(BorderRadius::circular(RADIUS_PILL))
                    .on_changed(move |app, q| (on_search)(app, q)),
            )
            .into_widget(),
        ];

        if !self.deck.tabs.is_empty() {
            row_items.push(SizedBox::new().width(10.0).into_widget());
            row_items.push(self.build_tabs_button(theme));
        }

        Row::new()
            .cross_axis_alignment(CrossAxisAlignment::Center)
            .children(row_items)
            .into_widget()
    }

    fn build_tab_bar(&self, tab: &TabEntry, theme: &WaosTheme) -> WidgetRef {
        let on_home_cb = self.on_select_page.clone();
        let home_btn = CupertinoButton::new(
            pill_badge("Home", false, theme),
            Some(Listener::new(move |app| (on_home_cb)(app, DeckPage::Home))),
        )
        .padding(EdgeInsets::ZERO);

        let step_cb = self.on_step_strip.clone();
        let overview_up = self.on_open_overview.clone();
        let overview_tap = self.on_open_overview.clone();

        let title_pill = GestureDetector::new()
            .on_tap(overview_tap)
            .on_horizontal_drag_end(Rc::new(move |app, details| {
                let vx = details.velocity.pixels_per_second.dx();
                if vx < -SWIPE_VELOCITY_THRESHOLD {
                    (step_cb)(app, 1);
                } else if vx > SWIPE_VELOCITY_THRESHOLD {
                    (step_cb)(app, -1);
                }
            }))
            .on_vertical_drag_end(Rc::new(move |app, details| {
                let vy = details.velocity.pixels_per_second.dy();
                if vy < -SWIPE_VELOCITY_THRESHOLD {
                    overview_up.call(app);
                }
            }))
            .child(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(theme.pill_bg)
                        .border_radius(BorderRadius::circular(RADIUS_PILL))
                        .border(Border::all(
                            theme.border,
                            1.0,
                            BorderStyle::Solid,
                            BorderSide::STROKE_ALIGN_INSIDE,
                        )),
                )
                .child(
                    Padding::new(EdgeInsets::symmetric(8.0, 14.0)).child(
                        Row::new()
                            .main_axis_alignment(MainAxisAlignment::Center)
                            .cross_axis_alignment(CrossAxisAlignment::Center)
                            .children(vec![
                                Expanded::new(
                                    Text::new(tab.display_title())
                                        .style(
                                            TextStyle::new()
                                                .color(theme.text_primary)
                                                .font_size(14.0)
                                                .font_weight(FontWeight::W500),
                                        )
                                        .text_align(TextAlign::Center)
                                        .max_lines(1)
                                        .overflow(TextOverflow::Ellipsis),
                                )
                                .into_widget(),
                            ]),
                    ),
                ),
            );

        Row::new()
            .cross_axis_alignment(CrossAxisAlignment::Center)
            .children(vec![
                home_btn.into_widget(),
                SizedBox::new().width(10.0).into_widget(),
                Expanded::new(title_pill).into_widget(),
                SizedBox::new().width(10.0).into_widget(),
                self.build_tabs_button(theme),
            ])
            .into_widget()
    }

    fn build_tabs_button(&self, theme: &WaosTheme) -> WidgetRef {
        let count = self.deck.tabs.len();
        CupertinoButton::new(
            pill_badge(format!("{count}"), false, theme),
            Some(self.on_open_overview.clone()),
        )
        .padding(EdgeInsets::ZERO)
        .into_widget()
    }

    fn build_overview_layer(&self, theme: &WaosTheme) -> WidgetRef {
        let cards: Vec<WidgetRef> = self
            .tabs
            .iter()
            .map(|(entry, handle)| self.build_overview_card(entry, handle.as_ref(), theme))
            .collect();

        let grid = SingleChildScrollView::new()
            .padding(EdgeInsets::from_ltrb(16.0, 20.0, 16.0, 16.0))
            .child(Wrap::new().spacing(14.0).run_spacing(16.0).children(cards));

        let on_home = self.on_select_page.clone();
        let home_btn = CupertinoButton::new(
            pill_badge("+ Home", false, theme),
            Some(Listener::new(move |app| (on_home)(app, DeckPage::Home))),
        )
        .padding(EdgeInsets::ZERO);

        let done_btn = CupertinoButton::new(
            pill_badge("Done", true, theme),
            Some(self.on_close_overview.clone()),
        )
        .padding(EdgeInsets::ZERO);

        let count_label = Text::new(if self.deck.tabs.len() == 1 {
            "1 Tab".to_owned()
        } else {
            format!("{} Tabs", self.deck.tabs.len())
        })
        .style(
            TextStyle::new()
                .color(theme.text_secondary)
                .font_size(13.0)
                .font_weight(FontWeight::W500),
        );

        let toolbar = DecoratedBox::new(
            BoxDecoration::new()
                .color(theme.surface)
                .border(top_hairline(theme)),
        )
        .child(
            SizedBox::new().height(DECK_BAR_HEIGHT).child(
                Padding::new(EdgeInsets::symmetric(10.0, 16.0)).child(
                    Row::new()
                        .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .children(vec![
                            home_btn.into_widget(),
                            count_label.into_widget(),
                            done_btn.into_widget(),
                        ]),
                ),
            ),
        );

        DecoratedBox::new(BoxDecoration::new().color(theme.overview_bg))
            .child(
                Column::new()
                    .cross_axis_alignment(CrossAxisAlignment::Stretch)
                    .children(vec![
                        Expanded::new(grid).into_widget(),
                        toolbar.into_widget(),
                    ]),
            )
            .into_widget()
    }

    fn build_overview_card(
        &self,
        entry: &TabEntry,
        handle: Option<&GuestViewHandle>,
        theme: &WaosTheme,
    ) -> WidgetRef {
        let is_current = self.deck.active == DeckPage::Tab(entry.view_id);
        let view_id = entry.view_id;

        let close_btn_cb = self.on_close_tab.clone();
        let close_btn = CupertinoButton::new(
            DecoratedBox::new(
                BoxDecoration::new()
                    .color(theme.surface_elevated)
                    .border_radius(BorderRadius::circular(11.0)),
            )
            .child(
                SizedBox::new().width(22.0).height(22.0).child(
                    waft::Center::new().child(
                        Text::new("×").style(
                            TextStyle::new()
                                .color(theme.text_secondary)
                                .font_size(14.0)
                                .font_weight(FontWeight::BOLD),
                        ),
                    ),
                ),
            )
            .into_widget(),
            Some(Listener::new(move |app| (close_btn_cb)(app, view_id))),
        )
        .padding(EdgeInsets::ZERO);

        let header = Padding::new(EdgeInsets::from_ltrb(10.0, 8.0, 8.0, 8.0)).child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children(vec![
                    app_icon_squircle(entry.display_title(), &entry.app_id, 20.0, false, theme),
                    SizedBox::new().width(6.0).into_widget(),
                    Expanded::new(
                        Text::new(entry.display_title())
                            .style(
                                TextStyle::new()
                                    .color(theme.text_primary)
                                    .font_size(12.0)
                                    .font_weight(FontWeight::W500),
                            )
                            .max_lines(1)
                            .overflow(TextOverflow::Ellipsis),
                    )
                    .into_widget(),
                    close_btn.into_widget(),
                ]),
        );

        let preview_content = match handle {
            Some(h) => IgnorePointer::new()
                .ignoring(true)
                .child(CompositionLayerView::new(h.layer.clone()))
                .into_widget(),
            None => DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
                .child(SizedBox::new())
                .into_widget(),
        };

        let preview = ClipRRect::new()
            .border_radius(BorderRadiusGeometry::from(BorderRadius::circular(10.0)))
            .child(preview_content);

        let select_cb = self.on_select_page.clone();
        let swipe_close_cb = self.on_close_tab.clone();
        let card = card_box(
            theme,
            RADIUS_CARD,
            is_current,
            SizedBox::new()
                .width(172.0)
                .height(236.0)
                .child(
                    Column::new()
                        .cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .children(vec![
                            header.into_widget(),
                            Expanded::new(
                                Padding::new(EdgeInsets::from_ltrb(6.0, 0.0, 6.0, 6.0))
                                    .child(preview),
                            )
                            .into_widget(),
                        ]),
                )
                .into_widget(),
        );

        GestureDetector::new()
            .on_tap(Listener::new(move |app| {
                (select_cb)(app, DeckPage::Tab(view_id));
            }))
            .on_horizontal_drag_end(Rc::new(move |app, details| {
                if details.velocity.pixels_per_second.dx().abs() > 350.0 {
                    (swipe_close_cb)(app, view_id);
                }
            }))
            .child(card)
            .into_widget()
    }
}

fn top_hairline(theme: &WaosTheme) -> Border {
    Border {
        top: BorderSide::new(
            theme.border,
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
    use std::cell::RefCell;

    use waft::testing::{WidgetTester, find};
    use waft::ui::{TargetPlatform, ViewId};
    use waft_cupertino::{CupertinoTheme, CupertinoThemeData};
    use waft_test::{TestPlatform, TestView};

    use super::*;

    fn sample_launcher() -> LauncherModel {
        LauncherModel {
            rows: vec![AppRowModel {
                id: "zed".to_owned(),
                name: "Zed".to_owned(),
                source_label: "dist/zed.wasm".to_owned(),
                state: AppRowState::Running,
            }],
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
        tester.pump_widget(waft::Directionality::new(
            waft::TextDirection::Ltr,
            CupertinoTheme::new(
                CupertinoThemeData::new().with_brightness(waft::Brightness::Dark),
                DeckView {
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
                }
                .into_widget(),
            )
            .into_widget(),
        ));
        tester.pump();

        assert!(
            !find::text("Allow \"zed\" access?")
                .evaluate(&tester)
                .is_empty()
        );
        tester.tap(find::text("Allow"));
        tester.pump();
        assert_eq!(*resolved.borrow(), Some((7, Decision::Allow)));
        assert!(launched.borrow().is_empty());
    }
}
