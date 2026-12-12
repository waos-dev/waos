//! `Packages` browse tab: clean search bar, grouped `APPS` & `TOOLS` sections, and Apple App
//! Store-style tinted action pills (`Get`, `Update`, `Open`, `Remove`).

use std::rc::Rc;

use waft::{
    BorderRadius, Center, Column, CrossAxisAlignment, CustomScrollView, EdgeInsetsGeometry,
    Expanded, FontWeight, IntoWidget, Listener, MainAxisSize, Padding, Row, SizedBox,
    SliverChildListDelegate, SliverList, SliverPadding, Text, TextAlign, TextEditingControllerRef,
    TextOverflow, TextStyle, ValueChanged, WidgetRef,
};
use waft_cupertino::{
    CupertinoActivityIndicator, CupertinoIcons, CupertinoScrollbar, CupertinoSearchTextField,
};
use waos_cap_packages::Presentation;

use crate::logic::sources::{
    PackageInstallState, StoreModel, StorePackageModel, filter_store_packages, package_subtitle,
    split_by_presentation,
};
use crate::ui::components::{WaosTheme, app_icon_squircle};

use super::controls::{
    PillStyle, glyph_tile, grouped_card, pill_button, section_header, trash_icon_button,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_packages_tab(
    model: &StoreModel,
    query: &str,
    search_controller: TextEditingControllerRef,
    theme: &WaosTheme,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
    on_switch_to_sources: Listener,
) -> WidgetRef {
    if model.packages.is_empty() {
        return build_empty_packages(model.sources.is_empty(), theme, on_switch_to_sources);
    }

    let filtered = filter_store_packages(&model.packages, query);
    let search_bar = Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 10.0, 16.0, 4.0))
        .child(
            SizedBox::new().height(32.0).child(
                CupertinoSearchTextField::new()
                    .controller(search_controller)
                    .placeholder("Search packages")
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
                            .color(theme.text_tertiary),
                    )
                    .item_size(14.0)
                    .border_radius(BorderRadius::circular(8.0))
                    .padding(EdgeInsetsGeometry::from_ltrb(4.0, 5.0, 6.0, 5.0))
                    .prefix_insets(EdgeInsetsGeometry::from_ltrb(8.0, 0.0, 2.0, 0.0))
                    .suffix_insets(EdgeInsetsGeometry::from_ltrb(0.0, 0.0, 6.0, 0.0)),
            ),
        )
        .into_widget();

    let body = if filtered.is_empty() {
        Center::new()
            .child(
                Text::new("No matching packages").style(
                    TextStyle::new()
                        .font_size(13.5)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                ),
            )
            .into_widget()
    } else {
        let (apps, tools) = split_by_presentation(&filtered);
        let mut items: Vec<WidgetRef> = Vec::new();
        if !apps.is_empty() {
            items.push(section_header("APPS", theme));
            let rows = apps
                .into_iter()
                .map(|pkg| {
                    build_package_row(
                        pkg,
                        theme,
                        on_install.clone(),
                        on_uninstall.clone(),
                        on_open_app.clone(),
                    )
                })
                .collect();
            items.push(grouped_card(rows, 66.0, theme));
        }
        if !tools.is_empty() {
            items.push(section_header("COMMAND-LINE TOOLS", theme));
            let rows = tools
                .into_iter()
                .map(|pkg| {
                    build_package_row(
                        pkg,
                        theme,
                        on_install.clone(),
                        on_uninstall.clone(),
                        on_open_app.clone(),
                    )
                })
                .collect();
            items.push(grouped_card(rows, 66.0, theme));
        }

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
        .children([search_bar, Expanded::new(body).into_widget()])
        .into_widget()
}

fn build_empty_packages(
    no_sources: bool,
    theme: &WaosTheme,
    on_switch_to_sources: Listener,
) -> WidgetRef {
    let title = if no_sources {
        "No Package Sources"
    } else {
        "No Packages Found"
    };
    let subtitle = if no_sources {
        "Add a source to browse and install apps or command-line tools."
    } else {
        "Configured sources did not return any packages."
    };

    let mut items = vec![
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
    ];
    if no_sources {
        items.push(
            Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 8.0, 0.0, 0.0))
                .child(pill_button(
                    "Add Source...",
                    PillStyle::TintedAccent,
                    theme,
                    on_switch_to_sources,
                ))
                .into_widget(),
        );
    }

    Center::new()
        .child(
            Padding::new(EdgeInsetsGeometry::all(28.0)).child(
                Column::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(6.0)
                    .children(items),
            ),
        )
        .into_widget()
}

fn build_package_row(
    pkg: &StorePackageModel,
    theme: &WaosTheme,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
) -> WidgetRef {
    let icon = match pkg.presentation {
        Presentation::Window => app_icon_squircle(
            &pkg.name,
            &pkg.id,
            pkg.icon_bytes.clone(),
            40.0,
            false,
            theme,
        ),
        Presentation::Terminal => glyph_tile(
            CupertinoIcons::chevron_left_slash_chevron_right(),
            40.0,
            17.0,
            theme,
        ),
    };

    let subtitle = package_subtitle(pkg);
    let info = Expanded::new(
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
                            .color(theme.text_secondary),
                    )
                    .into_widget(),
            ]),
    )
    .into_widget();

    let id = pkg.id.clone();
    let trailing: WidgetRef = match pkg.state {
        PackageInstallState::Available => {
            let install_cb = on_install;
            pill_button(
                "Get",
                PillStyle::TintedAccent,
                theme,
                Listener::new(move |app| (install_cb)(app, id.clone())),
            )
        }
        PackageInstallState::Installing => SizedBox::new()
            .width(56.0)
            .height(26.0)
            .child(Center::new().child(CupertinoActivityIndicator::new().radius(8.0)))
            .into_widget(),
        PackageInstallState::Installed { updatable: true } => {
            let install_cb = on_install;
            let uninstall_cb = on_uninstall;
            let id_up = id.clone();
            Row::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(6.0)
                .children([
                    pill_button(
                        "Update",
                        PillStyle::TintedAccent,
                        theme,
                        Listener::new(move |app| (install_cb)(app, id_up.clone())),
                    ),
                    trash_icon_button(
                        theme,
                        Listener::new(move |app| (uninstall_cb)(app, id.clone())),
                    ),
                ])
                .into_widget()
        }
        PackageInstallState::Installed { updatable: false } => match pkg.presentation {
            Presentation::Window => {
                let open_cb = on_open_app;
                let uninstall_cb = on_uninstall;
                let id_open = id.clone();
                Row::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(6.0)
                    .children([
                        pill_button(
                            "Open",
                            PillStyle::NeutralAccent,
                            theme,
                            Listener::new(move |app| (open_cb)(app, id_open.clone())),
                        ),
                        trash_icon_button(
                            theme,
                            Listener::new(move |app| (uninstall_cb)(app, id.clone())),
                        ),
                    ])
                    .into_widget()
            }
            Presentation::Terminal => {
                let uninstall_cb = on_uninstall;
                pill_button(
                    "Remove",
                    PillStyle::NeutralMuted,
                    theme,
                    Listener::new(move |app| (uninstall_cb)(app, id.clone())),
                )
            }
        },
    };

    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 10.0, 14.0, 10.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([icon, info, trailing]),
        )
        .into_widget()
}
