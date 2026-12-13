//! Dedicated `Sources` screen pushed via `CupertinoPageRoute` from Packages:
//! manage package repositories and sideload local `.wapk` / `.wasm` files.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BuildContext, Center, Color,
    Column, CrossAxisAlignment, EdgeInsetsGeometry, Expanded, FontWeight, Handle, IntoWidget,
    Listener, MainAxisSize, Padding, Ref, Row, SizedBox, SliverChildListDelegate, SliverList,
    SliverPadding, State, StateData, StatefulWidget, Text, TextAlign, TextEditingController,
    TextEditingControllerLeaf, TextEditingControllerRef, TextOverflow, TextStyle, ValueChanged,
    WidgetRef,
};
use waft_cupertino::{CupertinoActivityIndicator, CupertinoIcons, CupertinoTextField};

use crate::logic::sources::{
    SourceEntryModel, SourceKind, SourceStatus, StoreModel, describe_source,
};
use crate::ui::components::{
    PageChrome, PageScaffoldSpec, RADIUS_BUTTON, WaosScrollView, WaosTheme,
};

use super::controls::{
    PillStyle, grouped_card, inline_error_banner, nav_icon_button, nav_row, pill_button,
    section_header, tinted_glyph_tile, trash_icon_button,
};

/// Pushed screen for managing subscribed package sources and installing local package files.
pub struct SourcesPage {
    pub model: StoreModel,
    pub chrome: PageChrome,
    pub on_refresh: Listener,
    pub on_add_source: ValueChanged<String>,
    pub on_remove_source: ValueChanged<String>,
    pub on_install_file: Listener,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for SourcesPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourcesPage")
            .field("sources", &self.model.sources.len())
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for SourcesPage {
    type State = SourcesPageState;

    fn create_state(&self) -> SourcesPageState {
        SourcesPageState {
            state: StateData::new(),
            source_controller: None,
        }
    }
}

pub struct SourcesPageState {
    state: StateData<SourcesPage>,
    source_controller: Option<Ref<TextEditingController>>,
}

impl SourcesPageState {
    fn submit_source(self: Handle<Self>, app: &mut App) {
        let Some(ctrl) = app.get(self).source_controller.clone() else {
            return;
        };
        let raw = ctrl.text_value(app).trim().to_owned();
        if raw.is_empty() {
            return;
        }
        ctrl.clear(app);
        let cb = self.widget(app).on_add_source.clone();
        cb(app, raw);
    }
}

impl State for SourcesPageState {
    type Widget = SourcesPage;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let ctrl = TextEditingController::new(app);
        app.get_mut(self).source_controller = Some(ctrl);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(ctrl) = app.get_mut(self).source_controller.take() {
            ctrl.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let w = self.widget(app);
        let model = w.model.clone();
        let chrome = w.chrome.clone();
        let on_refresh = w.on_refresh.clone();
        let on_remove_source = w.on_remove_source.clone();
        let on_install_file = w.on_install_file.clone();
        let on_dismiss_error = w.on_dismiss_error.clone();

        let source_ctrl = app
            .get(self)
            .source_controller
            .as_ref()
            .expect("initialized in init_state")
            .erase();

        let trailing: WidgetRef = if model.refreshing {
            SizedBox::new()
                .width(30.0)
                .height(30.0)
                .child(Center::new().child(CupertinoActivityIndicator::new().radius(7.0)))
                .into_widget()
        } else {
            nav_icon_button(CupertinoIcons::arrow_clockwise(), false, &theme, on_refresh)
        };

        let mut sections: Vec<WidgetRef> = Vec::new();
        if let Some(err) = &model.error {
            sections.push(inline_error_banner(err, &theme, on_dismiss_error));
        }

        let add_bar = build_add_source_bar(
            &theme,
            source_ctrl,
            Listener::new(move |app| self.submit_source(app)),
        );
        sections.push(add_bar);

        let mut scroll_items: Vec<WidgetRef> = Vec::new();
        if model.sources.is_empty() {
            scroll_items.push(build_empty_sources(&theme));
        } else {
            let rows: Vec<WidgetRef> = model
                .sources
                .iter()
                .map(|src| build_source_row(src, &theme, on_remove_source.clone()))
                .collect();
            scroll_items.push(section_header("SUBSCRIBED SOURCES", &theme));
            scroll_items.push(grouped_card(rows, 62.0, &theme));
        }

        scroll_items.push(section_header("LOCAL PACKAGE", &theme));
        scroll_items.push(grouped_card(
            vec![nav_row(
                tinted_glyph_tile(
                    CupertinoIcons::tray_arrow_down(),
                    32.0,
                    16.0,
                    theme.accent,
                    theme.accent_tint,
                ),
                "Install from File...",
                Some("Choose a local .wapk package or .wasm binary"),
                None,
                &theme,
                on_install_file,
            )],
            56.0,
            &theme,
        ));

        let list = WaosScrollView::new([SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
            0.0, 0.0, 0.0, 20.0,
        ))
        .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(
            scroll_items,
        ))))
        .into_widget()])
        .into_widget();
        sections.push(Expanded::new(list).into_widget());

        let body = Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(sections)
            .into_widget();

        chrome.build_page(
            app,
            context,
            PageScaffoldSpec {
                title: "Sources".to_owned(),
                previous_title: Some("Packages".to_owned()),
                middle: None,
                trailing: Some(trailing),
                body,
                on_escape: None,
            },
        )
    }
}

fn build_empty_sources(theme: &WaosTheme) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(28.0, 24.0, 28.0, 12.0))
        .child(
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(6.0)
                .children([
                    Text::new("No Sources Configured")
                        .text_align(TextAlign::Center)
                        .style(
                            TextStyle::new()
                                .font_size(14.0)
                                .font_weight(FontWeight::W600)
                                .letter_spacing(0.0)
                                .color(theme.text_primary),
                        )
                        .into_widget(),
                    Text::new(
                        "Enter a GitHub repository, HTTPS domain, or LAN server (waos repo serve).",
                    )
                    .text_align(TextAlign::Center)
                    .style(
                        TextStyle::new()
                            .font_size(12.5)
                            .letter_spacing(0.0)
                            .color(theme.text_secondary),
                    )
                    .into_widget(),
                ]),
        )
        .into_widget()
}

fn build_add_source_bar(
    theme: &WaosTheme,
    controller: TextEditingControllerRef,
    on_submit: Listener,
) -> WidgetRef {
    let submit_enter = on_submit.clone();
    let field = Expanded::new(
        CupertinoTextField::new()
            .controller(controller)
            .placeholder("github.com/owner/repo, host:port, or URL")
            .style(
                TextStyle::new()
                    .font_size(13.0)
                    .letter_spacing(0.0)
                    .color(theme.text_primary),
            )
            .placeholder_style(Some(
                TextStyle::new()
                    .font_size(12.5)
                    .letter_spacing(0.0)
                    .color(theme.text_tertiary),
            ))
            .decoration(Some(
                BoxDecoration::new()
                    .color(theme.surface_elevated)
                    .border_radius(BorderRadius::circular(RADIUS_BUTTON))
                    .border(Border::all(
                        theme.divider,
                        1.0,
                        BorderStyle::Solid,
                        BorderSide::STROKE_ALIGN_INSIDE,
                    )),
            ))
            .padding(EdgeInsetsGeometry::from_ltrb(10.0, 7.0, 10.0, 7.0))
            .on_submitted(move |app, _| submit_enter.call(app)),
    )
    .into_widget();

    let add_btn = pill_button("Add", PillStyle::TintedAccent, theme, on_submit);

    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 12.0, 16.0, 4.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(8.0)
                .children([field, add_btn]),
        )
        .into_widget()
}

fn build_source_row(
    src: &SourceEntryModel,
    theme: &WaosTheme,
    on_remove: ValueChanged<String>,
) -> WidgetRef {
    let display = describe_source(&src.spec);
    let (icon_data, tint, tint_bg) = match display.kind {
        SourceKind::Local => (
            CupertinoIcons::folder_solid(),
            Color::from_argb(255, 255, 149, 0),
            Color::from_argb(32, 255, 149, 0),
        ),
        SourceKind::Lan => (
            CupertinoIcons::wifi(),
            Color::from_argb(255, 52, 199, 89),
            Color::from_argb(32, 52, 199, 89),
        ),
        SourceKind::GitHub => (
            CupertinoIcons::cube_box_fill(),
            Color::from_argb(255, 88, 86, 214),
            Color::from_argb(32, 88, 86, 214),
        ),
        SourceKind::Web => (CupertinoIcons::globe(), theme.accent, theme.accent_tint),
    };
    let icon = tinted_glyph_tile(icon_data, 36.0, 17.0, tint, tint_bg);

    let (subtitle, subtitle_color) = match &src.status {
        SourceStatus::Loading => (
            format!("{} · Updating...", display.kind_label),
            theme.text_secondary,
        ),
        SourceStatus::Ready { package_count } => {
            let noun = if *package_count == 1 {
                "package"
            } else {
                "packages"
            };
            (
                format!("{} · {package_count} {noun}", display.kind_label),
                theme.text_secondary,
            )
        }
        SourceStatus::Error(err) => (compact_error(err), theme.danger),
    };

    let info = Expanded::new(
        Column::new()
            .main_axis_size(MainAxisSize::Min)
            .cross_axis_alignment(CrossAxisAlignment::Start)
            .spacing(2.0)
            .children([
                Text::new(display.title)
                    .max_lines(1)
                    .overflow(TextOverflow::Ellipsis)
                    .style(
                        TextStyle::new()
                            .font_size(13.5)
                            .font_weight(FontWeight::W600)
                            .letter_spacing(0.0)
                            .color(theme.text_primary),
                    )
                    .into_widget(),
                Text::new(subtitle)
                    .max_lines(1)
                    .overflow(TextOverflow::Ellipsis)
                    .style(
                        TextStyle::new()
                            .font_size(11.5)
                            .letter_spacing(0.0)
                            .color(subtitle_color),
                    )
                    .into_widget(),
            ]),
    )
    .into_widget();

    let trailing: WidgetRef = match &src.status {
        SourceStatus::Loading => SizedBox::new()
            .width(26.0)
            .height(26.0)
            .child(Center::new().child(CupertinoActivityIndicator::new().radius(6.5)))
            .into_widget(),
        SourceStatus::Ready { .. } | SourceStatus::Error(_) => {
            let spec = src.spec.clone();
            trash_icon_button(
                theme,
                Listener::new(move |app| on_remove(app, spec.clone())),
            )
        }
    };

    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 10.0, 12.0, 10.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([icon, info, trailing]),
        )
        .into_widget()
}

fn compact_error(err: &str) -> String {
    let trimmed = err.trim();
    if trimmed.len() <= 72 {
        trimmed.to_owned()
    } else {
        format!("{}...", trimmed.chars().take(69).collect::<String>())
    }
}
