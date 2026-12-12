//! Shared native Cupertino Packages & Sources sheet for Desktop Launcher and Mobile Deck.
//!
//! Lets users add/remove static WaOS package sources (`waos repo serve`, LAN `host:port`,
//! `github.com/<owner>/<repo>`, or HTTPS URLs), browse GUI & CLI packages, and install, update,
//! open, or remove them with SHA-256 verification.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BlurStyle, Border, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle,
    BoxDecoration, BoxShadow, BuildContext, Center, ClipRSuperellipse, ColoredBox, Column,
    CrossAxisAlignment, CustomScrollView, DecoratedBox, DecorationPosition, EdgeInsets,
    EdgeInsetsGeometry, Expanded, Focus, FontWeight, GestureDetector, Handle, HitTestBehavior,
    Icon, IntoWidget, KeyEventResult, Listener, MainAxisAlignment, MainAxisSize, MouseRegion,
    Offset, Padding, Ref, RoundedSuperellipseBorder, Row, SafeArea, ShapeDecoration, SizedBox,
    SliverChildListDelegate, SliverList, SliverPadding, Stack, StackFit, State, StateData,
    StatefulWidget, Text, TextEditingController, TextEditingControllerLeaf, TextOverflow,
    TextStyle, ValueChanged, WidgetRef,
};
use waft_cupertino::{
    CupertinoActivityIndicator, CupertinoButton, CupertinoIcons, CupertinoScrollbar,
    CupertinoTextField,
};
use waft_services::{KeyEvent, LogicalKeyboardKey, SystemMouseCursors};
use waos_cap_packages::Presentation;

use crate::logic::sources::{
    PackageInstallState, SourceEntryModel, SourceStatus, StoreModel, StorePackageModel,
    package_subtitle,
};
use crate::ui::components::{RADIUS_BUTTON, RADIUS_CARD, WaosTheme, app_icon_squircle};

const DESKTOP_SHEET_WIDTH: f64 = 540.0;
const DESKTOP_SHEET_HEIGHT: f64 = 440.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackagesSheetPresentation {
    DesktopModal,
    MobileFullScreen,
}

/// Bundled callbacks for opening, browsing, and mutating package sources and packages.
#[derive(Clone)]
pub struct StoreActions {
    pub on_open: Listener,
    pub on_close: Listener,
    pub on_refresh: Listener,
    pub on_add_source: ValueChanged<String>,
    pub on_remove_source: ValueChanged<String>,
    pub on_install: ValueChanged<String>,
    pub on_uninstall: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl Default for StoreActions {
    fn default() -> Self {
        Self {
            on_open: Listener::new(|_| {}),
            on_close: Listener::new(|_| {}),
            on_refresh: Listener::new(|_| {}),
            on_add_source: Rc::new(|_, _| {}),
            on_remove_source: Rc::new(|_, _| {}),
            on_install: Rc::new(|_, _| {}),
            on_uninstall: Rc::new(|_, _| {}),
            on_dismiss_error: Listener::new(|_| {}),
        }
    }
}

/// Adaptive Packages & Sources sheet driven by [`StoreModel`] and host callbacks.
pub struct PackagesSheet {
    pub model: StoreModel,
    pub presentation: PackagesSheetPresentation,
    pub on_close: Listener,
    pub on_refresh: Listener,
    pub on_add_source: ValueChanged<String>,
    pub on_remove_source: ValueChanged<String>,
    pub on_install: ValueChanged<String>,
    pub on_uninstall: ValueChanged<String>,
    pub on_open_app: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for PackagesSheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackagesSheet")
            .field("presentation", &self.presentation)
            .field("sources", &self.model.sources.len())
            .field("packages", &self.model.packages.len())
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for PackagesSheet {
    type State = PackagesSheetState;

    fn create_state(&self) -> PackagesSheetState {
        PackagesSheetState {
            state: StateData::new(),
            source_controller: None,
        }
    }
}

pub struct PackagesSheetState {
    state: StateData<PackagesSheet>,
    source_controller: Option<Ref<TextEditingController>>,
}

impl PackagesSheetState {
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

impl State for PackagesSheetState {
    type Widget = PackagesSheet;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let controller = TextEditingController::new(app);
        app.get_mut(self).source_controller = Some(controller);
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
        let presentation = w.presentation;
        let on_close = w.on_close.clone();
        let on_refresh = w.on_refresh.clone();
        let on_remove_source = w.on_remove_source.clone();
        let on_install = w.on_install.clone();
        let on_uninstall = w.on_uninstall.clone();
        let on_open_app = w.on_open_app.clone();
        let on_dismiss_error = w.on_dismiss_error.clone();
        let controller = app
            .get(self)
            .source_controller
            .as_ref()
            .expect("initialized in init_state")
            .erase();

        let content = build_sheet_content(
            &model,
            &theme,
            controller,
            on_close.clone(),
            on_refresh,
            Listener::new(move |app| self.submit_source(app)),
            on_remove_source,
            on_install,
            on_uninstall,
            on_open_app,
            on_dismiss_error,
        );

        let esc_close = on_close.clone();
        match presentation {
            PackagesSheetPresentation::MobileFullScreen => {
                let page = DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
                    .child(SafeArea::new(content));
                Focus::new(page)
                    .autofocus(true)
                    .on_key_event(Rc::new(move |app, _, event| {
                        if matches!(event, KeyEvent::Down(_))
                            && event.logical_key() == LogicalKeyboardKey::ESCAPE
                        {
                            esc_close.call(app);
                            KeyEventResult::Handled
                        } else {
                            KeyEventResult::Ignored
                        }
                    }))
                    .into_widget()
            }
            PackagesSheetPresentation::DesktopModal => {
                let corners = BorderRadiusGeometry::circular(RADIUS_CARD);
                let card = DecoratedBox::new(
                    BoxDecoration::new()
                        .border_radius(BorderRadius::circular(RADIUS_CARD))
                        .box_shadow(vec![BoxShadow {
                            color: waft::Color::from_argb(64, 0, 0, 0),
                            offset: Offset::new(0.0, 14.0),
                            blur_radius: 36.0,
                            spread_radius: 0.0,
                            blur_style: BlurStyle::Normal,
                        }]),
                )
                .child(
                    ClipRSuperellipse::new().border_radius(corners).child(
                        DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                            BorderSide::new(
                                theme.border,
                                1.0,
                                BorderStyle::Solid,
                                BorderSide::STROKE_ALIGN_INSIDE,
                            ),
                            Some(corners),
                        )))
                        .position(DecorationPosition::Foreground)
                        .child(
                            DecoratedBox::new(BoxDecoration::new().color(theme.surface)).child(
                                SizedBox::new()
                                    .width(DESKTOP_SHEET_WIDTH)
                                    .height(DESKTOP_SHEET_HEIGHT)
                                    .child(content),
                            ),
                        ),
                    ),
                );

                // Dismiss on scrim tap, absorb taps inside the card itself.
                let scrim_tap = on_close;
                let modal = Stack::new().fit(StackFit::Expand).children([
                    GestureDetector::new()
                        .behavior(HitTestBehavior::Opaque)
                        .on_tap(scrim_tap)
                        .child(ColoredBox::new(theme.scrim).child(SizedBox::expand()))
                        .into_widget(),
                    Center::new()
                        .child(
                            GestureDetector::new()
                                .behavior(HitTestBehavior::Opaque)
                                .on_tap(Listener::new(|_| {}))
                                .child(card),
                        )
                        .into_widget(),
                ]);

                Focus::new(modal)
                    .autofocus(true)
                    .on_key_event(Rc::new(move |app, _, event| {
                        if matches!(event, KeyEvent::Down(_))
                            && event.logical_key() == LogicalKeyboardKey::ESCAPE
                        {
                            esc_close.call(app);
                            KeyEventResult::Handled
                        } else {
                            KeyEventResult::Ignored
                        }
                    }))
                    .into_widget()
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_sheet_content(
    model: &StoreModel,
    theme: &WaosTheme,
    controller: waft::TextEditingControllerRef,
    on_close: Listener,
    on_refresh: Listener,
    on_submit_source: Listener,
    on_remove_source: ValueChanged<String>,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
    on_dismiss_error: Listener,
) -> WidgetRef {
    let header = build_header(model.refreshing, theme, on_refresh, on_close);
    let add_bar = build_add_source_bar(theme, controller, on_submit_source);

    let mut sections: Vec<WidgetRef> = vec![header, hairline(theme), add_bar];

    if !model.sources.is_empty() {
        sections.push(build_sources_list(&model.sources, theme, on_remove_source));
    }

    if let Some(err) = &model.error {
        sections.push(build_inline_error(err, theme, on_dismiss_error));
    }

    sections.push(hairline(theme));
    sections.push(
        Expanded::new(build_packages_list(
            &model.packages,
            !model.sources.is_empty(),
            theme,
            on_install,
            on_uninstall,
            on_open_app,
        ))
        .into_widget(),
    );

    Column::new()
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .children(sections)
        .into_widget()
}

fn build_header(
    refreshing: bool,
    theme: &WaosTheme,
    on_refresh: Listener,
    on_close: Listener,
) -> WidgetRef {
    let title = Text::new("Packages")
        .style(
            TextStyle::new()
                .font_size(15.0)
                .font_weight(FontWeight::W600)
                .letter_spacing(-0.1)
                .color(theme.text_primary),
        )
        .into_widget();

    let refresh_control: WidgetRef = if refreshing {
        SizedBox::new()
            .width(28.0)
            .height(28.0)
            .child(Center::new().child(CupertinoActivityIndicator::new().radius(7.0)))
            .into_widget()
    } else {
        CupertinoButton::new(
            SizedBox::new()
                .width(28.0)
                .height(28.0)
                .child(
                    Center::new().child(
                        Icon::new(Some(CupertinoIcons::arrow_clockwise()))
                            .size(16.0)
                            .color(theme.text_secondary),
                    ),
                )
                .into_widget(),
            Some(on_refresh),
        )
        .padding(EdgeInsets::ZERO)
        .into_widget()
    };

    let done_btn = CupertinoButton::new(
        Text::new("Done")
            .style(
                TextStyle::new()
                    .font_size(13.5)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.0)
                    .color(theme.accent),
            )
            .into_widget(),
        Some(on_close),
    )
    .padding(EdgeInsets::from_ltrb(8.0, 4.0, 4.0, 4.0))
    .into_widget();

    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 10.0, 12.0, 10.0))
        .child(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .children([
                    title,
                    Row::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(6.0)
                        .children([refresh_control, done_btn])
                        .into_widget(),
                ]),
        )
        .into_widget()
}

fn build_add_source_bar(
    theme: &WaosTheme,
    controller: waft::TextEditingControllerRef,
    on_submit: Listener,
) -> WidgetRef {
    let submit_enter = on_submit.clone();
    let field = Expanded::new(
        CupertinoTextField::new()
            .controller(controller)
            .placeholder("Source URL, host:port, or github.com/owner/repo")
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
                        theme.border,
                        1.0,
                        BorderStyle::Solid,
                        BorderSide::STROKE_ALIGN_INSIDE,
                    )),
            ))
            .padding(EdgeInsetsGeometry::from_ltrb(10.0, 7.0, 10.0, 7.0))
            .on_submitted(move |app, _| submit_enter.call(app)),
    )
    .into_widget();

    let add_btn = sheet_pill_button("Add", true, theme, on_submit);

    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 10.0, 16.0, 8.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(8.0)
                .children([field, add_btn]),
        )
        .into_widget()
}

fn build_sources_list(
    sources: &[SourceEntryModel],
    theme: &WaosTheme,
    on_remove: ValueChanged<String>,
) -> WidgetRef {
    let mut rows: Vec<WidgetRef> = Vec::with_capacity(sources.len());
    for src in sources {
        let status_widget: WidgetRef = match &src.status {
            SourceStatus::Loading => CupertinoActivityIndicator::new().radius(6.0).into_widget(),
            SourceStatus::Ready { package_count } => Text::new(format!("{package_count}"))
                .style(
                    TextStyle::new()
                        .font_size(11.5)
                        .letter_spacing(0.0)
                        .color(theme.text_tertiary),
                )
                .into_widget(),
            SourceStatus::Error(err) => Text::new(compact_error(err))
                .max_lines(1)
                .overflow(TextOverflow::Ellipsis)
                .style(
                    TextStyle::new()
                        .font_size(11.5)
                        .letter_spacing(0.0)
                        .color(theme.danger),
                )
                .into_widget(),
        };

        let spec = src.spec.clone();
        let remove_cb = on_remove.clone();
        let remove_btn = CupertinoButton::new(
            SizedBox::new()
                .width(22.0)
                .height(22.0)
                .child(
                    Center::new().child(
                        Icon::new(Some(CupertinoIcons::clear()))
                            .size(13.0)
                            .color(theme.text_tertiary),
                    ),
                )
                .into_widget(),
            Some(Listener::new(move |app| (remove_cb)(app, spec.clone()))),
        )
        .padding(EdgeInsets::ZERO)
        .into_widget();

        rows.push(
            Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 2.0, 12.0, 4.0))
                .child(
                    Row::new()
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(8.0)
                        .children([
                            Expanded::new(
                                Text::new(&src.spec)
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis)
                                    .style(
                                        TextStyle::new()
                                            .font_size(12.0)
                                            .letter_spacing(0.0)
                                            .color(theme.text_secondary),
                                    ),
                            )
                            .into_widget(),
                            status_widget,
                            remove_btn,
                        ]),
                )
                .into_widget(),
        );
    }

    Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 0.0, 0.0, 6.0))
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children(rows),
        )
        .into_widget()
}

fn build_inline_error(error: &str, theme: &WaosTheme, on_dismiss: Listener) -> WidgetRef {
    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 0.0, 12.0, 8.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(8.0)
                .children([
                    Expanded::new(
                        Text::new(error)
                            .max_lines(2)
                            .overflow(TextOverflow::Ellipsis)
                            .style(
                                TextStyle::new()
                                    .font_size(12.0)
                                    .letter_spacing(0.0)
                                    .color(theme.danger),
                            ),
                    )
                    .into_widget(),
                    CupertinoButton::new(
                        Icon::new(Some(CupertinoIcons::clear()))
                            .size(14.0)
                            .color(theme.text_tertiary)
                            .into_widget(),
                        Some(on_dismiss),
                    )
                    .padding(EdgeInsets::ZERO)
                    .into_widget(),
                ]),
        )
        .into_widget()
}

fn build_packages_list(
    packages: &[StorePackageModel],
    has_sources: bool,
    theme: &WaosTheme,
    on_install: ValueChanged<String>,
    on_uninstall: ValueChanged<String>,
    on_open_app: ValueChanged<String>,
) -> WidgetRef {
    if packages.is_empty() {
        let title = if has_sources {
            "No packages in configured sources"
        } else {
            "No packages yet"
        };
        return Center::new()
            .child(
                Padding::new(EdgeInsetsGeometry::all(24.0)).child(
                    Column::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(6.0)
                        .children([
                            Text::new(title)
                                .style(
                                    TextStyle::new()
                                        .font_size(14.0)
                                        .font_weight(FontWeight::W600)
                                        .letter_spacing(0.0)
                                        .color(theme.text_primary),
                                )
                                .into_widget(),
                            Text::new("Add a LAN repo (waos repo serve) or GitHub source above.")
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
            .into_widget();
    }

    let mut items: Vec<WidgetRef> = Vec::with_capacity(packages.len());
    for (idx, pkg) in packages.iter().enumerate() {
        items.push(build_package_row(
            pkg,
            theme,
            on_install.clone(),
            on_uninstall.clone(),
            on_open_app.clone(),
        ));
        if idx + 1 < packages.len() {
            items.push(
                Padding::new(EdgeInsetsGeometry::from_ltrb(68.0, 0.0, 16.0, 0.0))
                    .child(hairline(theme))
                    .into_widget(),
            );
        }
    }

    CupertinoScrollbar::new(
        CustomScrollView::new().slivers([SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
            0.0, 4.0, 0.0, 12.0,
        ))
        .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(
            items,
        ))))
        .into_widget()]),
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
        Presentation::Terminal => terminal_package_icon(theme),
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
            sheet_pill_button(
                "Get",
                true,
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
                    sheet_pill_button(
                        "Update",
                        true,
                        theme,
                        Listener::new(move |app| (install_cb)(app, id_up.clone())),
                    ),
                    trash_button(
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
                        sheet_pill_button(
                            "Open",
                            false,
                            theme,
                            Listener::new(move |app| (open_cb)(app, id_open.clone())),
                        ),
                        trash_button(
                            theme,
                            Listener::new(move |app| (uninstall_cb)(app, id.clone())),
                        ),
                    ])
                    .into_widget()
            }
            Presentation::Terminal => {
                let uninstall_cb = on_uninstall;
                sheet_pill_button(
                    "Remove",
                    false,
                    theme,
                    Listener::new(move |app| (uninstall_cb)(app, id.clone())),
                )
            }
        },
    };

    Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 9.0, 16.0, 9.0))
        .child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([icon, info, trailing]),
        )
        .into_widget()
}

fn terminal_package_icon(theme: &WaosTheme) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(9.0);
    ClipRSuperellipse::new()
        .border_radius(corners)
        .child(
            DecoratedBox::new(BoxDecoration::new().color(theme.surface_elevated)).child(
                DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                    BorderSide::new(
                        theme.border,
                        1.0,
                        BorderStyle::Solid,
                        BorderSide::STROKE_ALIGN_INSIDE,
                    ),
                    Some(corners),
                )))
                .position(DecorationPosition::Foreground)
                .child(
                    SizedBox::new().width(40.0).height(40.0).child(
                        Center::new().child(
                            Icon::new(Some(CupertinoIcons::chevron_left_slash_chevron_right()))
                                .size(18.0)
                                .color(theme.text_secondary),
                        ),
                    ),
                ),
            ),
        )
        .into_widget()
}

fn sheet_pill_button(label: &str, primary: bool, theme: &WaosTheme, on_tap: Listener) -> WidgetRef {
    let (bg, fg) = if primary {
        (theme.accent, waft::Color::from_argb(255, 255, 255, 255))
    } else {
        (theme.hover_fill, theme.text_primary)
    };
    MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new().on_tap(on_tap).child(
                DecoratedBox::new(
                    BoxDecoration::new()
                        .color(bg)
                        .border_radius(BorderRadius::circular(13.0)),
                )
                .child(
                    Padding::new(EdgeInsetsGeometry::from_ltrb(13.0, 5.0, 13.0, 5.0)).child(
                        Text::new(label).style(
                            TextStyle::new()
                                .font_size(12.5)
                                .font_weight(FontWeight::W600)
                                .letter_spacing(0.0)
                                .color(fg),
                        ),
                    ),
                ),
            ),
        )
        .into_widget()
}

fn trash_button(theme: &WaosTheme, on_tap: Listener) -> WidgetRef {
    CupertinoButton::new(
        SizedBox::new()
            .width(26.0)
            .height(26.0)
            .child(
                Center::new().child(
                    Icon::new(Some(CupertinoIcons::trash()))
                        .size(15.0)
                        .color(theme.text_tertiary),
                ),
            )
            .into_widget(),
        Some(on_tap),
    )
    .padding(EdgeInsets::ZERO)
    .into_widget()
}

fn hairline(theme: &WaosTheme) -> WidgetRef {
    ColoredBox::new(theme.divider)
        .child(SizedBox::new().height(1.0))
        .into_widget()
}

fn compact_error(err: &str) -> String {
    let short = err.lines().next().unwrap_or(err).trim();
    if short.chars().count() <= 38 {
        short.to_owned()
    } else {
        let mut s: String = short.chars().take(35).collect();
        s.push_str("...");
        s
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use waft::testing::{WidgetTester, find};
    use waft_cupertino::CupertinoApp;

    use super::*;

    #[test]
    fn packages_sheet_renders_sources_and_dispatches_get_open_and_remove() {
        let installed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let removed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let i_cb = installed.clone();
        let o_cb = opened.clone();
        let r_cb = removed.clone();

        let model = StoreModel {
            open: true,
            refreshing: false,
            sources: vec![SourceEntryModel {
                spec: "192.168.1.10:8080".to_owned(),
                status: SourceStatus::Ready { package_count: 2 },
            }],
            packages: vec![
                StorePackageModel {
                    id: "zed".to_owned(),
                    name: "Zed".to_owned(),
                    version: Some("0.1.0".to_owned()),
                    installed_version: Some("0.1.0".to_owned()),
                    description: Some("Code editor".to_owned()),
                    presentation: Presentation::Window,
                    icon_bytes: None,
                    source_spec: Some("192.168.1.10:8080".to_owned()),
                    package_ref: Some("zed.wapk".to_owned()),
                    sha256: Some("0".repeat(64)),
                    state: PackageInstallState::Installed { updatable: false },
                },
                StorePackageModel {
                    id: "wget".to_owned(),
                    name: "GNU Wget".to_owned(),
                    version: Some("1.25.0".to_owned()),
                    installed_version: None,
                    description: Some("Network downloader".to_owned()),
                    presentation: Presentation::Terminal,
                    icon_bytes: None,
                    source_spec: Some("192.168.1.10:8080".to_owned()),
                    package_ref: Some("wget.wapk".to_owned()),
                    sha256: Some("1".repeat(64)),
                    state: PackageInstallState::Available,
                },
                StorePackageModel {
                    id: "brush".to_owned(),
                    name: "Brush".to_owned(),
                    version: None,
                    installed_version: None,
                    description: None,
                    presentation: Presentation::Terminal,
                    icon_bytes: None,
                    source_spec: None,
                    package_ref: None,
                    sha256: None,
                    state: PackageInstallState::Installed { updatable: false },
                },
            ],
            error: None,
        };

        let mut tester = WidgetTester::new();
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(PackagesSheet {
                    model,
                    presentation: PackagesSheetPresentation::DesktopModal,
                    on_close: Listener::new(|_| {}),
                    on_refresh: Listener::new(|_| {}),
                    on_add_source: Rc::new(|_, _| {}),
                    on_remove_source: Rc::new(|_, _| {}),
                    on_install: Rc::new(move |_, id| i_cb.borrow_mut().push(id)),
                    on_uninstall: Rc::new(move |_, id| r_cb.borrow_mut().push(id)),
                    on_open_app: Rc::new(move |_, id| o_cb.borrow_mut().push(id)),
                    on_dismiss_error: Listener::new(|_| {}),
                })
                .into_widget(),
        );
        tester.pump();

        assert!(!find::text("Packages").evaluate(&tester).is_empty());
        assert!(!find::text("192.168.1.10:8080").evaluate(&tester).is_empty());
        assert!(!find::text("GNU Wget").evaluate(&tester).is_empty());

        tester.tap(find::text("Get"));
        tester.pump();
        assert_eq!(*installed.borrow(), vec!["wget".to_owned()]);

        tester.tap(find::text("Open"));
        tester.pump();
        assert_eq!(*opened.borrow(), vec!["zed".to_owned()]);

        tester.tap(find::text("Remove"));
        tester.pump();
        assert_eq!(*removed.borrow(), vec!["brush".to_owned()]);
    }
}
