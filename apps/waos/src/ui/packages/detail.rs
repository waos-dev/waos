//! Package detail screen pushed via `CupertinoPageRoute` when tapping any package row.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Center, Column, CrossAxisAlignment, EdgeInsetsGeometry, Expanded,
    FontWeight, IntoWidget, Listener, MainAxisSize, Padding, Row, SizedBox,
    SliverChildListDelegate, SliverList, SliverPadding, StatelessWidget, Text, TextOverflow,
    TextStyle, ValueChanged, WidgetRef,
};
use waos_cap_packages::Presentation;

use crate::logic::sources::{
    PackageInstallState, StoreModel, StorePackageModel, describe_source, format_package_size,
};
use crate::ui::components::{
    PageChrome, PageScaffoldSpec, WaosScrollView, WaosTheme, app_icon_squircle,
};

use super::controls::{
    destructive_card_button, grouped_card, info_row, inline_error_banner, nav_row,
    package_action_controls, package_icon_hero, section_header,
};

/// Detail page for a single package showing its description, dependencies, CLI commands, and metadata.
pub struct PackageDetailPage {
    pub pkg_id: String,
    pub model: StoreModel,
    pub chrome: PageChrome,
    pub on_install: ValueChanged<String>,
    pub on_uninstall: ValueChanged<String>,
    pub on_open_app: ValueChanged<String>,
    pub on_select_dependency: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for PackageDetailPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackageDetailPage")
            .field("pkg_id", &self.pkg_id)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for PackageDetailPage {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let pkg = self.model.packages.iter().find(|p| p.id == self.pkg_id);

        let title = pkg
            .map(|p| p.name.clone())
            .unwrap_or_else(|| self.pkg_id.clone());

        let body = match pkg {
            Some(pkg) => build_detail_body(
                pkg,
                &self.model,
                &theme,
                self.on_install.clone(),
                self.on_uninstall.clone(),
                self.on_open_app.clone(),
                self.on_select_dependency.clone(),
                self.on_dismiss_error.clone(),
            ),
            None => Center::new()
                .child(
                    Text::new("Package is no longer available.").style(
                        TextStyle::new()
                            .font_size(14.0)
                            .letter_spacing(0.0)
                            .color(theme.text_secondary),
                    ),
                )
                .into_widget(),
        };

        self.chrome.build_page(
            app,
            context,
            PageScaffoldSpec {
                title,
                previous_title: Some("Packages".to_owned()),
                middle: None,
                trailing: None,
                body,
                on_escape: None,
            },
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn build_detail_body(
    pkg: &StorePackageModel,
    model: &StoreModel,
    theme: &WaosTheme,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
    on_select_dependency: ValueChanged<String>,
    on_dismiss_error: Listener,
) -> WidgetRef {
    let mut sections: Vec<WidgetRef> = Vec::new();
    if let Some(err) = &model.error {
        sections.push(inline_error_banner(err, theme, on_dismiss_error));
    }

    sections.push(build_hero_header(
        pkg,
        theme,
        on_install,
        on_uninstall.clone(),
        on_open_app,
    ));

    if let Some(desc) = pkg
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.push(section_header("ABOUT", theme));
        sections.push(grouped_card(
            vec![
                Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 12.0, 14.0, 12.0))
                    .child(
                        Text::new(desc).style(
                            TextStyle::new()
                                .font_size(13.5)
                                .letter_spacing(0.0)
                                .color(theme.text_primary),
                        ),
                    )
                    .into_widget(),
            ],
            14.0,
            theme,
        ));
    }

    if !pkg.dependencies.is_empty() {
        sections.push(section_header("DEPENDENCIES", theme));
        let dep_rows: Vec<WidgetRef> = pkg
            .dependencies
            .iter()
            .map(|dep_id| build_dependency_row(dep_id, model, theme, on_select_dependency.clone()))
            .collect();
        sections.push(grouped_card(dep_rows, 56.0, theme));
    }

    if !pkg.commands.is_empty() {
        sections.push(section_header("COMMANDS", theme));
        sections.push(grouped_card(
            vec![build_commands_row(&pkg.commands, theme)],
            14.0,
            theme,
        ));
    }

    sections.push(section_header("INFORMATION", theme));
    sections.push(build_info_section(pkg, theme));

    if matches!(pkg.state, PackageInstallState::Installed { .. }) {
        let remove_id = pkg.id.clone();
        sections.push(SizedBox::new().height(18.0).into_widget());
        sections.push(destructive_card_button(
            "Remove Package",
            theme,
            Listener::new(move |app| on_uninstall(app, remove_id.clone())),
        ));
    }

    WaosScrollView::new([
        SliverPadding::new(EdgeInsetsGeometry::from_ltrb(0.0, 4.0, 0.0, 24.0))
            .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(
                sections,
            ))))
            .into_widget(),
    ])
    .into_widget()
}

fn build_hero_header(
    pkg: &StorePackageModel,
    theme: &WaosTheme,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
) -> WidgetRef {
    let icon = package_icon_hero(
        &pkg.id,
        app_icon_squircle(
            &pkg.name,
            &pkg.id,
            pkg.icon_bytes.clone(),
            60.0,
            false,
            theme,
        ),
    );

    let version_line = match (&pkg.installed_version, &pkg.version) {
        (Some(inst), Some(rem)) if inst != rem => format!("v{inst} → v{rem}"),
        (_, Some(v)) | (Some(v), None) => format!("v{v}"),
        (None, None) => String::new(),
    };
    let subtitle = if version_line.is_empty() {
        pkg.id.clone()
    } else {
        format!("{version_line} · {}", pkg.id)
    };

    let actions = package_action_controls(
        pkg,
        false,
        theme,
        on_install,
        on_uninstall,
        on_open_app,
        None,
    );

    Padding::new(EdgeInsetsGeometry::from_ltrb(18.0, 16.0, 18.0, 8.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(14.0)
                .children([
                    icon,
                    Expanded::new(
                        Column::new()
                            .main_axis_size(MainAxisSize::Min)
                            .cross_axis_alignment(CrossAxisAlignment::Start)
                            .spacing(3.0)
                            .children([
                                Text::new(&pkg.name)
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis)
                                    .style(
                                        TextStyle::new()
                                            .font_size(18.0)
                                            .font_weight(FontWeight::W700)
                                            .letter_spacing(-0.2)
                                            .color(theme.text_primary),
                                    )
                                    .into_widget(),
                                Text::new(subtitle)
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis)
                                    .style(
                                        TextStyle::new()
                                            .font_size(12.5)
                                            .letter_spacing(0.0)
                                            .color(theme.text_secondary),
                                    )
                                    .into_widget(),
                            ]),
                    )
                    .into_widget(),
                    actions,
                ]),
        )
        .into_widget()
}

fn build_dependency_row(
    dep_id: &str,
    model: &StoreModel,
    theme: &WaosTheme,
    on_select_dependency: ValueChanged<String>,
) -> WidgetRef {
    let found = model.packages.iter().find(|p| p.id == dep_id);
    let title = found.map(|p| p.name.as_str()).unwrap_or(dep_id);
    let installed = found.is_some_and(StorePackageModel::is_installed);
    let (status_label, status_color) = if installed {
        ("Installed", theme.text_secondary)
    } else {
        ("Auto-installs", theme.accent)
    };
    let leading = app_icon_squircle(
        title,
        dep_id,
        found.and_then(|p| p.icon_bytes.clone()),
        32.0,
        false,
        theme,
    );

    let target_id = dep_id.to_owned();
    nav_row(
        leading,
        title,
        Some(dep_id),
        Some((status_label, status_color)),
        theme,
        Listener::new(move |app| on_select_dependency(app, target_id.clone())),
    )
}

fn build_commands_row(commands: &[String], theme: &WaosTheme) -> WidgetRef {
    const MAX_SHOWN: usize = 12;
    let summary = if commands.len() <= MAX_SHOWN {
        commands.join(", ")
    } else {
        let head = commands[..MAX_SHOWN].join(", ");
        let remaining = commands.len() - MAX_SHOWN;
        format!("{head}  (+{remaining} more)")
    };

    Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 11.0, 14.0, 11.0))
        .child(
            Text::new(summary).style(
                TextStyle::new()
                    .font_size(12.5)
                    .letter_spacing(0.0)
                    .color(theme.text_primary),
            ),
        )
        .into_widget()
}

fn build_info_section(pkg: &StorePackageModel, theme: &WaosTheme) -> WidgetRef {
    let mut rows: Vec<WidgetRef> = vec![
        info_row("Package ID", &pkg.id, theme),
        info_row(
            "Kind",
            match pkg.presentation {
                Presentation::Window => "Application",
                Presentation::Terminal => "Command-Line Tool",
            },
            theme,
        ),
    ];

    if let Some(ver) = &pkg.installed_version {
        rows.push(info_row("Installed", ver, theme));
    }
    if let Some(ver) = &pkg.version {
        rows.push(info_row("Latest", ver, theme));
    }
    let source_label = pkg
        .source_spec
        .as_deref()
        .map(|spec| describe_source(spec).title)
        .unwrap_or_else(|| "Installed locally".to_owned());
    rows.push(info_row("Source", &source_label, theme));

    if let Some(size) = pkg.size {
        rows.push(info_row("Size", &format_package_size(size), theme));
    }
    if let Some(license) = pkg.license.as_deref().filter(|s| !s.trim().is_empty()) {
        rows.push(info_row("License", license, theme));
    }
    if let Some(repo) = pkg.repository.as_deref().filter(|s| !s.trim().is_empty()) {
        rows.push(info_row("Repository", repo, theme));
    }

    let _ = SizedBox::new();
    grouped_card(rows, 14.0, theme)
}
