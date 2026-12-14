//! Primary App Store-inspired `Packages` screen:
//! - Spring-sliding `Discover` | `Installed` switcher + `Sources` / `Refresh` nav actions.
//! - Scalable `Discover` layout: scrollbar-free category chips (`All`, `Apps`, `CLI Tools`),
//!   Spotlight (`PageView` with animated dots on phone, width-filling card grid on wide screens),
//!   and preview-capped sections adapting between one grouped card (phone) and two side-by-side
//!   column cards (wide). A section shows `See All` only while it hides packages.
//! - Smooth `AnimatedSwitcher` cross-fades across segment/category/search transitions and `Hero`
//!   icon flight into `PackageDetailPage`.

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use waft::{
    AnimatedSwitcher, App, Axis, BorderRadius, BuildContext, Center, Column, CrossAxisAlignment,
    Curves, EdgeInsetsGeometry, Expanded, FontWeight, GestureDetector, Handle, HitTestBehavior,
    IntoWidget, KeyedSubtree, LayoutBuilder, Listenable, Listener, MainAxisSize, MouseRegion,
    Padding, Ref, Row, ScrollBehaviorRef, ScrollConfiguration, SingleChildScrollView, SizedBox,
    SliverChildListDelegate, SliverList, SliverPadding, State, StateData, StatefulWidget, Text,
    TextAlign, TextEditingController, TextEditingControllerLeaf, TextEditingControllerRef,
    TextOverflow, TextStyle, ValueChanged, ValueKey, WidgetRef,
};
use waft_cupertino::{CupertinoIcons, CupertinoSearchTextField};
use waft_services::SystemMouseCursors;

use crate::logic::sources::{
    PackageInstallState, SourceStatus, StoreModel, StorePackageModel, filter_installed_packages,
    filter_store_packages, package_subtitle, split_by_presentation, updatable_count,
};
use crate::ui::components::{
    PageChrome, PageScaffoldSpec, WaosScrollView, WaosTheme, app_icon_squircle, pop_page,
};

use super::controls::{
    GROUPED_CARD_SIDE_INSET, PillStyle, filter_chip, glyph_tile, grouped_card,
    grouped_card_surface, inline_error_banner, nav_icon_button, nav_refresh_action, nav_row,
    no_scrollbar_behavior, package_action_controls, package_icon_hero, pill_button,
    segmented_switcher, store_section_header, tinted_glyph_tile,
};
use super::spotlight::build_spotlight_shelf;

/// Breakpoint switching package lists from single-column (phone) to 2-column (desktop/tablet).
const TWO_COLUMN_BREAKPOINT: f64 = 560.0;
/// Packages previewed per section in `Discover -> All` on compact widths.
const COMPACT_SECTION_PREVIEW_LIMIT: usize = 4;
/// Packages previewed per section in `Discover -> All` on wide widths (four rows of two).
const WIDE_SECTION_PREVIEW_LIMIT: usize = 8;
/// Maximum GUI apps highlighted in the Spotlight shelf.
const SPOTLIGHT_CARD_LIMIT: usize = 6;
/// Gutter between the two column cards of a wide package grid.
const PACKAGE_GRID_GUTTER: f64 = 16.0;
/// Hairline inset of a package row: icon (42) + row padding (14) + spacing (12).
const PACKAGE_ROW_HAIRLINE_INSET: f64 = 68.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowseSegment {
    Discover,
    Installed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoverCategory {
    All,
    Apps,
    CliTools,
}

#[derive(Clone)]
pub(super) struct RowActions {
    pub(super) on_install: ValueChanged<String>,
    pub(super) on_uninstall: ValueChanged<String>,
    pub(super) on_open_app: ValueChanged<String>,
    pub(super) on_select_package: ValueChanged<String>,
}

/// Primary package management screen pushed from Home via `CupertinoPageRoute`.
pub struct PackagesPage {
    pub model: StoreModel,
    pub chrome: PageChrome,
    pub on_refresh: Listener,
    pub on_install: ValueChanged<String>,
    pub on_uninstall: ValueChanged<String>,
    pub on_open_app: ValueChanged<String>,
    pub on_select_package: ValueChanged<String>,
    pub on_open_sources: Listener,
    pub on_install_file: Listener,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for PackagesPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackagesPage")
            .field("packages", &self.model.packages.len())
            .field("sources", &self.model.sources.len())
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for PackagesPage {
    type State = PackagesPageState;

    fn create_state(&self) -> PackagesPageState {
        PackagesPageState {
            state: StateData::new(),
            segment: BrowseSegment::Discover,
            category: DiscoverCategory::All,
            search_controller: None,
            search_query: String::new(),
        }
    }
}

pub struct PackagesPageState {
    state: StateData<PackagesPage>,
    segment: BrowseSegment,
    category: DiscoverCategory,
    search_controller: Option<Ref<TextEditingController>>,
    search_query: String,
}

impl PackagesPageState {
    fn on_search_typed(self: Handle<Self>, app: &mut App) {
        let next = app
            .get(self)
            .search_controller
            .as_ref()
            .map(|c| c.text_value(app).to_owned())
            .unwrap_or_default();
        if app.get(self).search_query != next {
            self.set_state(app, |s| s.search_query = next);
        }
    }

    fn select_segment(self: Handle<Self>, app: &mut App, segment: BrowseSegment) {
        if app.get(self).segment != segment {
            self.set_state(app, |s| s.segment = segment);
        }
    }

    fn select_category(self: Handle<Self>, app: &mut App, category: DiscoverCategory) {
        if app.get(self).category != category {
            self.set_state(app, |s| s.category = category);
        }
    }

    fn handle_escape(self: Handle<Self>, app: &mut App, context: BuildContext) {
        if !app.get(self).search_query.is_empty() {
            if let Some(ctrl) = app.get(self).search_controller.clone() {
                ctrl.clear(app);
            }
            self.set_state(app, |s| s.search_query.clear());
            return;
        }
        if app.get(self).segment == BrowseSegment::Discover
            && app.get(self).category != DiscoverCategory::All
        {
            self.set_state(app, |s| s.category = DiscoverCategory::All);
            return;
        }
        pop_page(app, context);
    }
}

impl State for PackagesPageState {
    type Widget = PackagesPage;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let ctrl = TextEditingController::new(app);
        ctrl.add_listener(app, Listener::new(move |app| self.on_search_typed(app)));
        app.get_mut(self).search_controller = Some(ctrl);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(ctrl) = app.get_mut(self).search_controller.take() {
            ctrl.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let no_scrollbars = no_scrollbar_behavior(app, context);
        let w = self.widget(app);
        let model = w.model.clone();
        let chrome = w.chrome.clone();
        let on_refresh = w.on_refresh.clone();
        let on_install = w.on_install.clone();
        let on_uninstall = w.on_uninstall.clone();
        let on_open_app = w.on_open_app.clone();
        let on_select_package = w.on_select_package.clone();
        let on_open_sources = w.on_open_sources.clone();
        let on_install_file = w.on_install_file.clone();
        let on_dismiss_error = w.on_dismiss_error.clone();

        let (segment, category, query, search_ctrl) = {
            let st = app.get(self);
            (
                st.segment,
                st.category,
                st.search_query.clone(),
                st.search_controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .erase(),
            )
        };

        let any_source_error = model
            .sources
            .iter()
            .any(|s| matches!(s.status, SourceStatus::Error(_)));
        let has_updates = updatable_count(&model.packages) > 0;

        let switcher = segmented_switcher(
            "Discover",
            "Installed",
            segment == BrowseSegment::Installed,
            has_updates.then_some(theme.accent),
            &theme,
            Listener::new(move |app| self.select_segment(app, BrowseSegment::Discover)),
            Listener::new(move |app| self.select_segment(app, BrowseSegment::Installed)),
        );

        let trailing = build_trailing_actions(
            model.refreshing,
            any_source_error,
            &theme,
            on_open_sources.clone(),
            on_refresh,
        );

        let mut sections: Vec<WidgetRef> = Vec::new();
        if let Some(err) = &model.error {
            sections.push(inline_error_banner(err, &theme, on_dismiss_error));
        }

        let on_select_category: ValueChanged<DiscoverCategory> =
            Rc::new(move |app, next| self.select_category(app, next));

        let list_body = build_browse_body(
            &model,
            segment,
            category,
            &query,
            search_ctrl,
            &theme,
            no_scrollbars,
            on_select_category,
            on_install,
            on_uninstall,
            on_open_app,
            on_select_package,
            on_open_sources,
            on_install_file,
        );
        sections.push(Expanded::new(list_body).into_widget());

        let body = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(sections)
            .into_widget();

        chrome.build_page(
            app,
            context,
            PageScaffoldSpec {
                title: "Packages".to_owned(),
                previous_title: Some("WaOS".to_owned()),
                middle: Some(switcher),
                trailing: Some(trailing),
                body,
                on_escape: Some(Listener::new(move |app| self.handle_escape(app, context))),
            },
        )
    }
}

fn build_trailing_actions(
    refreshing: bool,
    source_error: bool,
    theme: &WaosTheme,
    on_open_sources: Listener,
    on_refresh: Listener,
) -> WidgetRef {
    let sources_btn = nav_icon_button(
        CupertinoIcons::square_stack_3d_up(),
        source_error,
        theme,
        on_open_sources,
    );
    let refresh_btn = nav_refresh_action(refreshing, theme, on_refresh);

    Row::new()
        .main_axis_size(MainAxisSize::Min)
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(4.0)
        .children([sources_btn, refresh_btn])
        .into_widget()
}

#[allow(clippy::too_many_arguments)]
fn build_browse_body(
    model: &StoreModel,
    segment: BrowseSegment,
    category: DiscoverCategory,
    query: &str,
    search_controller: TextEditingControllerRef,
    theme: &WaosTheme,
    no_scrollbars: ScrollBehaviorRef,
    on_select_category: ValueChanged<DiscoverCategory>,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
    on_select_package: ValueChanged<String>,
    on_open_sources: Listener,
    on_install_file: Listener,
) -> WidgetRef {
    if segment == BrowseSegment::Discover && model.packages.is_empty() {
        return build_empty_discover(
            model.sources.is_empty(),
            theme,
            on_open_sources,
            on_install_file,
        );
    }

    let search_bar = build_search_bar(search_controller, theme);
    let actions = RowActions {
        on_install,
        on_uninstall,
        on_open_app,
        on_select_package,
    };

    let model_owned = model.clone();
    let query_owned = query.to_owned();
    let theme_copy = *theme;
    let is_searching = !query.trim().is_empty();
    let transition_key = format!("{segment:?}:{category:?}:{is_searching}");

    let scroll_area = LayoutBuilder::new(move |_app, _ctx, constraints| {
        let two_columns = constraints.max_width >= TWO_COLUMN_BREAKPOINT;
        let items = match segment {
            BrowseSegment::Discover => build_discover_sections(
                &model_owned,
                category,
                &query_owned,
                two_columns,
                &theme_copy,
                &no_scrollbars,
                &on_select_category,
                &actions,
            ),
            BrowseSegment::Installed => build_installed_sections(
                &model_owned,
                &query_owned,
                two_columns,
                &theme_copy,
                &actions,
                on_install_file.clone(),
            ),
        };

        let content: WidgetRef = if items.is_empty() {
            Center::new()
                .child(
                    Text::new(if query_owned.trim().is_empty() {
                        "No packages installed yet"
                    } else {
                        "No matching packages"
                    })
                    .style(
                        TextStyle::new()
                            .font_size(13.5)
                            .letter_spacing(0.0)
                            .color(theme_copy.text_secondary),
                    ),
                )
                .into_widget()
        } else {
            WaosScrollView::new([SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
                0.0, 0.0, 0.0, 24.0,
            ))
            .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(
                items,
            ))))
            .into_widget()])
            .into_widget()
        };

        AnimatedSwitcher::new(Duration::from_millis(200))
            .switch_in_curve(Curves::ease_out_cubic())
            .switch_out_curve(Curves::ease_in_cubic())
            .child(KeyedSubtree::new(content).key(ValueKey::new(transition_key.clone()).into()))
            .into_widget()
    });

    Column::new()
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .children([search_bar, Expanded::new(scroll_area).into_widget()])
        .into_widget()
}

#[allow(clippy::too_many_arguments)]
fn build_discover_sections(
    model: &StoreModel,
    category: DiscoverCategory,
    query: &str,
    two_columns: bool,
    theme: &WaosTheme,
    no_scrollbars: &ScrollBehaviorRef,
    on_select_category: &ValueChanged<DiscoverCategory>,
    actions: &RowActions,
) -> Vec<WidgetRef> {
    let filtered = filter_store_packages(&model.packages, query);

    if !query.trim().is_empty() {
        if filtered.is_empty() {
            return Vec::new();
        }
        let count_label = count_caption(filtered.len(), "result", "results");
        let refs: Vec<&StorePackageModel> = filtered.iter().collect();
        return vec![
            store_section_header("Results", None, Some(count_label), theme),
            build_package_grid(&refs, false, two_columns, theme, actions),
        ];
    }

    let (apps, tools) = split_by_presentation(&filtered);
    let mut items: Vec<WidgetRef> = Vec::new();

    items.push(build_category_bar(
        category,
        theme,
        no_scrollbars,
        on_select_category,
    ));

    match category {
        DiscoverCategory::All => {
            if !apps.is_empty() {
                let featured: Vec<&StorePackageModel> =
                    apps.iter().copied().take(SPOTLIGHT_CARD_LIMIT).collect();
                items.push(preview_section_header(
                    "Apps",
                    apps.len(),
                    featured.len(),
                    ("app", "apps"),
                    see_all(on_select_category, DiscoverCategory::Apps),
                    theme,
                ));
                items.push(build_spotlight_shelf(
                    &featured,
                    two_columns,
                    theme,
                    no_scrollbars,
                    actions,
                ));
            }
            if !tools.is_empty() {
                let preview: Vec<&StorePackageModel> = tools
                    .iter()
                    .copied()
                    .take(section_preview_limit(two_columns))
                    .collect();
                items.push(preview_section_header(
                    "Command-Line Tools",
                    tools.len(),
                    preview.len(),
                    ("tool", "tools"),
                    see_all(on_select_category, DiscoverCategory::CliTools),
                    theme,
                ));
                items.push(build_package_grid(
                    &preview,
                    false,
                    two_columns,
                    theme,
                    actions,
                ));
            }
        }
        DiscoverCategory::Apps => {
            if !apps.is_empty() {
                items.push(store_section_header(
                    "Apps",
                    None,
                    Some(count_caption(apps.len(), "app", "apps")),
                    theme,
                ));
                items.push(build_package_grid(
                    &apps,
                    false,
                    two_columns,
                    theme,
                    actions,
                ));
            }
        }
        DiscoverCategory::CliTools => {
            if !tools.is_empty() {
                items.push(store_section_header(
                    "Command-Line Tools",
                    None,
                    Some(count_caption(tools.len(), "tool", "tools")),
                    theme,
                ));
                items.push(build_package_grid(
                    &tools,
                    false,
                    two_columns,
                    theme,
                    actions,
                ));
            }
        }
    }

    items
}

fn build_installed_sections(
    model: &StoreModel,
    query: &str,
    two_columns: bool,
    theme: &WaosTheme,
    actions: &RowActions,
    on_install_file: Listener,
) -> Vec<WidgetRef> {
    let filtered = filter_installed_packages(&model.packages, query);
    let mut items: Vec<WidgetRef> = Vec::new();

    if query.trim().is_empty() {
        let updatable: Vec<&StorePackageModel> = filtered
            .iter()
            .filter(|p| matches!(p.state, PackageInstallState::Installed { updatable: true }))
            .collect();
        let rest: Vec<StorePackageModel> = filtered
            .iter()
            .filter(|p| !matches!(p.state, PackageInstallState::Installed { updatable: true }))
            .cloned()
            .collect();

        if !updatable.is_empty() {
            let update_ids: Vec<String> = updatable.iter().map(|p| p.id.clone()).collect();
            let install_cb = actions.on_install.clone();
            let update_all = (
                "Update All",
                Listener::new(move |app| {
                    for id in &update_ids {
                        install_cb(app, id.clone());
                    }
                }),
            );
            items.push(store_section_header(
                "Updates",
                Some(update_all),
                None,
                theme,
            ));
            items.push(build_package_grid(
                &updatable,
                true,
                two_columns,
                theme,
                actions,
            ));
        }

        let (apps, tools) = split_by_presentation(&rest);
        if !apps.is_empty() {
            items.push(store_section_header(
                "Apps",
                None,
                Some(count_caption(apps.len(), "app", "apps")),
                theme,
            ));
            items.push(build_package_grid(&apps, true, two_columns, theme, actions));
        }
        if !tools.is_empty() {
            items.push(store_section_header(
                "Command-Line Tools",
                None,
                Some(count_caption(tools.len(), "tool", "tools")),
                theme,
            ));
            items.push(build_package_grid(
                &tools,
                true,
                two_columns,
                theme,
                actions,
            ));
        }

        items.push(store_section_header("Local Package", None, None, theme));
        items.push(grouped_card(
            vec![nav_row(
                tinted_glyph_tile(
                    CupertinoIcons::tray_arrow_down(),
                    32.0,
                    16.0,
                    theme.accent,
                    theme.accent_tint,
                ),
                "Install from File...",
                Some("Sideload a local .wapk or .wasm package"),
                None,
                theme,
                on_install_file,
            )],
            56.0,
            theme,
        ));
    } else if !filtered.is_empty() {
        let count_label = count_caption(filtered.len(), "result", "results");
        let refs: Vec<&StorePackageModel> = filtered.iter().collect();
        items.push(store_section_header(
            "Results",
            None,
            Some(count_label),
            theme,
        ));
        items.push(build_package_grid(&refs, true, two_columns, theme, actions));
    }

    items
}

fn build_category_bar(
    active: DiscoverCategory,
    theme: &WaosTheme,
    no_scrollbars: &ScrollBehaviorRef,
    on_select: &ValueChanged<DiscoverCategory>,
) -> WidgetRef {
    let entries = [
        ("All", DiscoverCategory::All),
        ("Apps", DiscoverCategory::Apps),
        ("CLI Tools", DiscoverCategory::CliTools),
    ];
    let chips: Vec<WidgetRef> = entries
        .into_iter()
        .map(|(label, cat)| {
            let cb = Rc::clone(on_select);
            filter_chip(
                label,
                active == cat,
                theme,
                Listener::new(move |app| cb(app, cat)),
            )
        })
        .collect();

    Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 8.0, 0.0, 2.0))
        .child(ScrollConfiguration::new(
            no_scrollbars.clone(),
            SingleChildScrollView::new()
                .scroll_direction(Axis::Horizontal)
                .padding(EdgeInsetsGeometry::from_ltrb(16.0, 0.0, 16.0, 0.0))
                .child(
                    Row::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(8.0)
                        .children(chips),
                ),
        ))
        .into_widget()
}

fn section_preview_limit(two_columns: bool) -> usize {
    if two_columns {
        WIDE_SECTION_PREVIEW_LIMIT
    } else {
        COMPACT_SECTION_PREVIEW_LIMIT
    }
}

fn see_all(on_select: &ValueChanged<DiscoverCategory>, category: DiscoverCategory) -> Listener {
    let on_select = Rc::clone(on_select);
    Listener::new(move |app| on_select(app, category))
}

/// Header of a section showing `displayed` of `total` packages: `See All` while some are hidden,
/// the count otherwise.
fn preview_section_header(
    title: &str,
    total: usize,
    displayed: usize,
    (singular, plural): (&str, &str),
    on_see_all: Listener,
    theme: &WaosTheme,
) -> WidgetRef {
    if total > displayed {
        store_section_header(title, Some(("See All", on_see_all)), None, theme)
    } else {
        let caption = count_caption(total, singular, plural);
        store_section_header(title, None, Some(caption), theme)
    }
}

/// Renders packages as one grouped card on compact widths, or as two side-by-side column cards
/// (left: first half, right: second half) separated by `PACKAGE_GRID_GUTTER` on wide widths.
fn build_package_grid(
    packages: &[&StorePackageModel],
    allow_cli_remove: bool,
    two_columns: bool,
    theme: &WaosTheme,
    actions: &RowActions,
) -> WidgetRef {
    let rows = |column: &[&StorePackageModel]| -> Vec<WidgetRef> {
        column
            .iter()
            .map(|pkg| build_package_row(pkg, allow_cli_remove, theme, actions))
            .collect()
    };
    if !two_columns {
        return grouped_card(rows(packages), PACKAGE_ROW_HAIRLINE_INSET, theme);
    }

    let (left, right) = packages.split_at(packages.len().div_ceil(2));
    let column_card = |column: &[&StorePackageModel]| -> WidgetRef {
        let card = if column.is_empty() {
            SizedBox::new().into_widget()
        } else {
            grouped_card_surface(rows(column), PACKAGE_ROW_HAIRLINE_INSET, theme)
        };
        Expanded::new(card).into_widget()
    };
    Padding::new(EdgeInsetsGeometry::from_ltrb(
        GROUPED_CARD_SIDE_INSET,
        0.0,
        GROUPED_CARD_SIDE_INSET,
        0.0,
    ))
    .child(
        Row::new()
            .cross_axis_alignment(CrossAxisAlignment::Start)
            .spacing(PACKAGE_GRID_GUTTER)
            .children([column_card(left), column_card(right)]),
    )
    .into_widget()
}

fn build_search_bar(search_controller: TextEditingControllerRef, theme: &WaosTheme) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 10.0, 16.0, 4.0))
        .child(
            SizedBox::new().height(34.0).child(
                CupertinoSearchTextField::new()
                    .controller(search_controller)
                    .placeholder("Search packages")
                    .style(
                        TextStyle::new()
                            .font_size(13.5)
                            .letter_spacing(0.0)
                            .color(theme.text_primary),
                    )
                    .placeholder_style(
                        TextStyle::new()
                            .font_size(13.5)
                            .letter_spacing(0.0)
                            .color(theme.text_tertiary),
                    )
                    .item_size(14.5)
                    .border_radius(BorderRadius::circular(9.0))
                    .padding(EdgeInsetsGeometry::from_ltrb(4.0, 5.0, 6.0, 5.0))
                    .prefix_insets(EdgeInsetsGeometry::from_ltrb(8.0, 0.0, 2.0, 0.0))
                    .suffix_insets(EdgeInsetsGeometry::from_ltrb(0.0, 0.0, 6.0, 0.0)),
            ),
        )
        .into_widget()
}

fn build_empty_discover(
    no_sources: bool,
    theme: &WaosTheme,
    on_open_sources: Listener,
    on_install_file: Listener,
) -> WidgetRef {
    let title = if no_sources {
        "No Package Sources"
    } else {
        "No Packages Found"
    };
    let subtitle = if no_sources {
        "Add a package source or install a local .wapk file."
    } else {
        "Configured sources did not return any packages."
    };

    Center::new()
        .child(
            Padding::new(EdgeInsetsGeometry::all(28.0)).child(
                Column::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(6.0)
                    .children([
                        glyph_tile(CupertinoIcons::cube_box(), 48.0, 22.0, theme),
                        SizedBox::new().height(4.0).into_widget(),
                        Text::new(title)
                            .text_align(TextAlign::Center)
                            .style(
                                TextStyle::new()
                                    .font_size(14.5)
                                    .font_weight(FontWeight::W600)
                                    .letter_spacing(-0.1)
                                    .color(theme.text_primary),
                            )
                            .into_widget(),
                        Text::new(subtitle)
                            .text_align(TextAlign::Center)
                            .style(
                                TextStyle::new()
                                    .font_size(12.5)
                                    .letter_spacing(0.0)
                                    .color(theme.text_secondary),
                            )
                            .into_widget(),
                        Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 10.0, 0.0, 0.0))
                            .child(
                                Row::new()
                                    .main_axis_size(MainAxisSize::Min)
                                    .spacing(8.0)
                                    .children([
                                        pill_button(
                                            "Manage Sources",
                                            PillStyle::TintedAccent,
                                            theme,
                                            on_open_sources,
                                        ),
                                        pill_button(
                                            "Install from File...",
                                            PillStyle::NeutralMuted,
                                            theme,
                                            on_install_file,
                                        ),
                                    ]),
                            )
                            .into_widget(),
                    ]),
            ),
        )
        .into_widget()
}

fn build_package_row(
    pkg: &StorePackageModel,
    allow_cli_remove: bool,
    theme: &WaosTheme,
    actions: &RowActions,
) -> WidgetRef {
    let icon = package_icon_hero(
        &pkg.id,
        app_icon_squircle(
            &pkg.name,
            &pkg.id,
            pkg.icon_bytes.clone(),
            42.0,
            false,
            theme,
        ),
    );

    let info_id = pkg.id.clone();
    let on_select_info = actions.on_select_package.clone();
    let info = Expanded::new(
        MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .child(
                GestureDetector::new()
                    .behavior(HitTestBehavior::Opaque)
                    .on_tap(Listener::new(move |app| {
                        on_select_info(app, info_id.clone());
                    }))
                    .child(
                        Column::new()
                            .main_axis_size(MainAxisSize::Min)
                            .cross_axis_alignment(CrossAxisAlignment::Start)
                            .spacing(2.0)
                            .children([
                                Text::new(&pkg.name)
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis)
                                    .style(
                                        TextStyle::new()
                                            .font_size(14.0)
                                            .font_weight(FontWeight::W600)
                                            .letter_spacing(-0.1)
                                            .color(theme.text_primary),
                                    )
                                    .into_widget(),
                                Text::new(package_subtitle(pkg))
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis)
                                    .style(
                                        TextStyle::new()
                                            .font_size(12.0)
                                            .letter_spacing(0.0)
                                            .color(theme.text_secondary),
                                    )
                                    .into_widget(),
                            ]),
                    ),
            ),
    )
    .into_widget();

    let action = package_action_controls(
        pkg,
        allow_cli_remove,
        theme,
        actions.on_install.clone(),
        actions.on_uninstall.clone(),
        actions.on_open_app.clone(),
        Some(actions.on_select_package.clone()),
    );

    let tap_icon_id = pkg.id.clone();
    let on_select_icon = actions.on_select_package.clone();
    let leading = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .behavior(HitTestBehavior::Opaque)
                .on_tap(Listener::new(move |app| {
                    on_select_icon(app, tap_icon_id.clone());
                }))
                .child(icon),
        )
        .into_widget();

    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 10.0, 14.0, 10.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([leading, info, action]),
        )
        .into_widget()
}

fn count_caption(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{count} {noun}")
}

#[cfg(test)]
mod tests {
    use waft::Size;
    use waft::testing::{WidgetTester, find};
    use waft_cupertino::CupertinoApp;
    use waos_cap_packages::Presentation;

    use super::*;

    const PHONE: Size = Size::new(390.0, 844.0);
    const IPAD_LANDSCAPE: Size = Size::new(1180.0, 820.0);

    fn package(name: &str, presentation: Presentation) -> StorePackageModel {
        StorePackageModel {
            id: format!("waos.app/{}", name.to_lowercase().replace(' ', "-")),
            name: name.to_owned(),
            version: Some("1.0.0".to_owned()),
            installed_version: None,
            description: None,
            homepage: None,
            repository: None,
            license: None,
            presentation,
            commands: Vec::new(),
            dependencies: Vec::new(),
            size: None,
            icon_bytes: None,
            source_spec: Some("list.waos.app".to_owned()),
            package_ref: None,
            sha256: None,
            state: PackageInstallState::Available,
        }
    }

    fn model(apps: &[&str], tools: &[&str]) -> StoreModel {
        let apps = apps.iter().map(|n| package(n, Presentation::Window));
        let tools = tools.iter().map(|n| package(n, Presentation::Terminal));
        StoreModel {
            packages: apps.chain(tools).collect(),
            ..StoreModel::default()
        }
    }

    fn pump_packages_page(tester: &mut WidgetTester, model: StoreModel, surface: Size) {
        tester.set_surface_size(Some(surface));
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(PackagesPage {
                    model,
                    chrome: PageChrome::Mobile,
                    on_refresh: Listener::new(|_| {}),
                    on_install: Rc::new(|_, _| {}),
                    on_uninstall: Rc::new(|_, _| {}),
                    on_open_app: Rc::new(|_, _| {}),
                    on_select_package: Rc::new(|_, _| {}),
                    on_open_sources: Listener::new(|_| {}),
                    on_install_file: Listener::new(|_| {}),
                    on_dismiss_error: Listener::new(|_| {}),
                })
                .into_widget(),
        );
        tester.pump();
    }

    fn pump_trailing_actions(tester: &mut WidgetTester, refreshing: bool) {
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(Center::new().child(build_trailing_actions(
                    refreshing,
                    false,
                    &WaosTheme::dark(),
                    Listener::new(|_| {}),
                    Listener::new(|_| {}),
                )))
                .into_widget(),
        );
        tester.pump();
    }

    #[test]
    fn refreshing_keeps_the_sources_button_in_place() {
        let sources_icon = CupertinoIcons::square_stack_3d_up();
        let mut tester = WidgetTester::new();

        pump_trailing_actions(&mut tester, false);
        let idle = tester.get_rect(find::by_icon(&sources_icon));
        pump_trailing_actions(&mut tester, true);
        let refreshing = tester.get_rect(find::by_icon(&sources_icon));

        assert_eq!((idle.left, idle.top), (refreshing.left, refreshing.top));
    }

    #[test]
    fn apps_section_offers_see_all_only_while_it_hides_apps() {
        let mut tester = WidgetTester::new();

        pump_packages_page(&mut tester, model(&["Zed", "Paint"], &[]), IPAD_LANDSCAPE);
        assert!(find::text("See All").evaluate(&tester).is_empty());
        assert!(!find::text("2 apps").evaluate(&tester).is_empty());

        let seven_apps = ["A1", "A2", "A3", "A4", "A5", "A6", "A7"];
        pump_packages_page(&mut tester, model(&seven_apps, &[]), IPAD_LANDSCAPE);
        assert!(!find::text("See All").evaluate(&tester).is_empty());
    }

    #[test]
    fn wide_screens_preview_more_tools_than_phones() {
        let six_tools = ["T1", "T2", "T3", "T4", "T5", "T6"];
        let mut tester = WidgetTester::new();

        pump_packages_page(&mut tester, model(&[], &six_tools), IPAD_LANDSCAPE);
        assert!(find::text("See All").evaluate(&tester).is_empty());
        assert!(!find::text("T6").evaluate(&tester).is_empty());

        pump_packages_page(&mut tester, model(&[], &six_tools), PHONE);
        assert!(!find::text("See All").evaluate(&tester).is_empty());
        assert!(find::text("T6").evaluate(&tester).is_empty());
    }

    #[test]
    fn wide_package_grid_splits_into_side_by_side_column_cards() {
        let mut tester = WidgetTester::new();

        pump_packages_page(
            &mut tester,
            model(&[], &["Tool A", "Tool B", "Tool C", "Tool D"]),
            IPAD_LANDSCAPE,
        );

        let first_left = tester.get_rect(find::text("Tool A"));
        let second_left = tester.get_rect(find::text("Tool B"));
        let first_right = tester.get_rect(find::text("Tool C"));
        assert_eq!(first_left.top, first_right.top);
        assert!(first_right.left > first_left.right + PACKAGE_GRID_GUTTER);
        assert_eq!(first_left.left, second_left.left);
        assert!(second_left.top > first_left.bottom);
    }
}
