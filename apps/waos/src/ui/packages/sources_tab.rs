//! `Sources` management tab: add new package repositories and inspect/remove subscribed sources.

use std::rc::Rc;

use waft::{
    Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, Center, Column,
    CrossAxisAlignment, CustomScrollView, EdgeInsets, EdgeInsetsGeometry, Expanded, FontWeight,
    Icon, IntoWidget, Listener, MainAxisSize, Padding, Row, SizedBox, SliverChildListDelegate,
    SliverList, SliverPadding, Text, TextAlign, TextEditingControllerRef, TextOverflow, TextStyle,
    ValueChanged, WidgetRef,
};
use waft_cupertino::{
    CupertinoActivityIndicator, CupertinoButton, CupertinoIcons, CupertinoScrollbar,
    CupertinoTextField,
};

use crate::logic::sources::{SourceEntryModel, SourceKind, SourceStatus, describe_source};
use crate::ui::components::{RADIUS_BUTTON, WaosTheme};

use super::controls::{PillStyle, glyph_tile, grouped_card, pill_button, section_header};

pub(super) fn build_sources_tab(
    sources: &[SourceEntryModel],
    source_controller: TextEditingControllerRef,
    theme: &WaosTheme,
    on_submit_source: Listener,
    on_remove_source: ValueChanged<String>,
) -> WidgetRef {
    let add_bar = build_add_source_bar(theme, source_controller, on_submit_source);

    let list_body = if sources.is_empty() {
        Center::new()
            .child(
                Padding::new(EdgeInsetsGeometry::all(28.0)).child(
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
                ),
            )
            .into_widget()
    } else {
        let rows: Vec<WidgetRef> = sources
            .iter()
            .map(|src| build_source_row(src, theme, on_remove_source.clone()))
            .collect();
        let items = vec![
            section_header("SUBSCRIBED SOURCES", theme),
            grouped_card(rows, 62.0, theme),
        ];

        CupertinoScrollbar::new(
            CustomScrollView::new().slivers([SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
                0.0, 0.0, 0.0, 16.0,
            ))
            .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(
                items,
            ))))
            .into_widget()]),
        )
        .into_widget()
    };

    Column::new()
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .children([add_bar, Expanded::new(list_body).into_widget()])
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
    let icon_data = match display.kind {
        SourceKind::Local => CupertinoIcons::folder(),
        SourceKind::Lan => CupertinoIcons::wifi(),
        SourceKind::GitHub => CupertinoIcons::cube_box(),
        SourceKind::Web => CupertinoIcons::globe(),
    };
    let icon = glyph_tile(icon_data, 36.0, 16.0, theme);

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

    let trailing_status: Option<WidgetRef> = matches!(src.status, SourceStatus::Loading)
        .then(|| CupertinoActivityIndicator::new().radius(7.0).into_widget());

    let spec = src.spec.clone();
    let remove_btn = CupertinoButton::new(
        SizedBox::new()
            .width(26.0)
            .height(26.0)
            .child(
                Center::new().child(
                    Icon::new(Some(CupertinoIcons::clear()))
                        .size(14.0)
                        .color(theme.text_tertiary),
                ),
            )
            .into_widget(),
        Some(Listener::new(move |app| (on_remove)(app, spec.clone()))),
    )
    .padding(EdgeInsets::ZERO)
    .into_widget();

    let mut row_children = vec![icon, info];
    if let Some(spinner) = trailing_status {
        row_children.push(spinner);
    }
    row_children.push(remove_btn);

    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 10.0, 10.0, 10.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children(row_children),
        )
        .into_widget()
}

fn compact_error(err: &str) -> String {
    let short = err.lines().next().unwrap_or(err).trim();
    if short.chars().count() <= 46 {
        short.to_owned()
    } else {
        let mut s: String = short.chars().take(43).collect();
        s.push_str("...");
        s
    }
}
