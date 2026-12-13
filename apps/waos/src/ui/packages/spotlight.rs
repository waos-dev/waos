//! Horizontal App Store-style Spotlight shelf for GUI applications:
//! - On compact/phone widths: snap-to-card `PageView` (`viewport_fraction: 0.84`, `pad_ends: false`)
//!   with animated pill page indicator dots and hidden scrollbars.
//! - On desktop/tablet widths: smooth scrollbar-free horizontal shelf showing 2.5+ cards.
//! - Each card pairs a `Hero`-wrapped icon (smooth flight into `PackageDetailPage`) with
//!   `PressableScale` tactile press feedback.

use std::fmt;
use std::time::Duration;

use waft::{
    AnimatedContainer, App, Axis, BlurStyle, BorderRadius, BorderRadiusGeometry, BorderSide,
    BorderStyle, BoxDecoration, BoxShadow, BuildContext, Center, Clip, ClipRSuperellipse, Color,
    Column, CrossAxisAlignment, Curves, DecoratedBox, DecorationPosition, EdgeInsetsGeometry,
    Expanded, FontWeight, Handle, IntoWidget, Listener, MainAxisAlignment, MainAxisSize, Offset,
    Padding, PageController, PageView, Ref, RoundedSuperellipseBorder, Row, ScrollBehaviorRef,
    ScrollConfiguration, ScrollControllerLeaf, ShapeDecoration, SingleChildScrollView, SizedBox,
    State, StateData, StatefulWidget, Text, TextOverflow, TextStyle, WidgetRef,
};

use crate::logic::sources::{PackageInstallState, StorePackageModel, describe_source};
use crate::ui::components::{PressableScale, WaosTheme, app_icon_squircle};

use super::browse::RowActions;
use super::controls::{hairline, package_action_controls, package_icon_hero};

/// Builds the responsive Spotlight shelf for featured GUI applications.
pub(super) fn build_spotlight_shelf(
    apps: &[&StorePackageModel],
    wide: bool,
    theme: &WaosTheme,
    no_scrollbars: &ScrollBehaviorRef,
    actions: &RowActions,
) -> WidgetRef {
    if wide {
        let cards: Vec<WidgetRef> = apps
            .iter()
            .map(|pkg| build_spotlight_card(pkg, Some(292.0), theme, actions))
            .collect();
        return Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 2.0, 0.0, 4.0))
            .child(ScrollConfiguration::new(
                no_scrollbars.clone(),
                SingleChildScrollView::new()
                    .scroll_direction(Axis::Horizontal)
                    .padding(EdgeInsetsGeometry::from_ltrb(16.0, 2.0, 16.0, 6.0))
                    .child(
                        Row::new()
                            .main_axis_size(MainAxisSize::Min)
                            .cross_axis_alignment(CrossAxisAlignment::Start)
                            .spacing(12.0)
                            .children(cards),
                    ),
            ))
            .into_widget();
    }

    let pages: Vec<WidgetRef> = apps
        .iter()
        .enumerate()
        .map(|(idx, pkg)| {
            let right_pad = if idx + 1 == apps.len() { 16.0 } else { 10.0 };
            Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 2.0, right_pad, 6.0))
                .child(build_spotlight_card(pkg, None, theme, actions))
                .into_widget()
        })
        .collect();

    SpotlightPageCarousel {
        pages,
        no_scrollbars: no_scrollbars.clone(),
    }
    .into_widget()
}

struct SpotlightPageCarousel {
    pages: Vec<WidgetRef>,
    no_scrollbars: ScrollBehaviorRef,
}

impl fmt::Debug for SpotlightPageCarousel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpotlightPageCarousel")
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for SpotlightPageCarousel {
    type State = SpotlightPageCarouselState;

    fn create_state(&self) -> SpotlightPageCarouselState {
        SpotlightPageCarouselState {
            state: StateData::new(),
            controller: None,
            active_page: 0,
        }
    }
}

struct SpotlightPageCarouselState {
    state: StateData<SpotlightPageCarousel>,
    controller: Option<Ref<PageController>>,
    active_page: usize,
}

impl State for SpotlightPageCarouselState {
    type Widget = SpotlightPageCarousel;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let ctrl = PageController::new(app, 0, true, 0.84, None, None);
        app.get_mut(self).controller = Some(ctrl);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(ctrl) = app.get_mut(self).controller.take() {
            ctrl.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let (controller, active_page) = {
            let st = app.get(self);
            (
                st.controller
                    .as_ref()
                    .expect("initialized in init_state")
                    .clone(),
                st.active_page,
            )
        };
        let w = self.widget(app);
        let page_count = w.pages.len();
        let pages = w.pages.clone();
        let no_scrollbars = w.no_scrollbars.clone();

        let pager = SizedBox::new().height(152.0).child(
            Padding::new(EdgeInsetsGeometry::from_ltrb(16.0, 0.0, 0.0, 0.0)).child(
                PageView::new()
                    .children(pages)
                    .controller(controller)
                    .pad_ends(false)
                    .page_snapping(true)
                    .clip_behavior(Clip::None)
                    .scroll_behavior(no_scrollbars)
                    .on_page_changed(move |app, idx| {
                        let next = idx.max(0) as usize;
                        if app.get(self).active_page != next {
                            self.set_state(app, |s| s.active_page = next);
                        }
                    }),
            ),
        );

        let mut stack = vec![pager.into_widget()];
        if page_count > 1 {
            let clamped = active_page.min(page_count - 1);
            let dots: Vec<WidgetRef> = (0..page_count)
                .map(|i| {
                    let is_active = i == clamped;
                    AnimatedContainer::new(Duration::from_millis(220))
                        .curve(Curves::ease_out_cubic())
                        .width(if is_active { 14.0 } else { 5.0 })
                        .height(5.0)
                        .decoration(
                            BoxDecoration::new()
                                .color(if is_active {
                                    theme.accent
                                } else {
                                    theme.border
                                })
                                .border_radius(BorderRadius::circular(2.5)),
                        )
                        .into_widget()
                })
                .collect();
            stack.push(
                Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 4.0, 0.0, 2.0))
                    .child(
                        Center::new().child(
                            Row::new()
                                .main_axis_size(MainAxisSize::Min)
                                .cross_axis_alignment(CrossAxisAlignment::Center)
                                .spacing(5.0)
                                .children(dots),
                        ),
                    )
                    .into_widget(),
            );
        }

        Column::new()
            .main_axis_size(MainAxisSize::Min)
            .cross_axis_alignment(CrossAxisAlignment::Stretch)
            .children(stack)
            .into_widget()
    }
}

fn build_spotlight_card(
    pkg: &StorePackageModel,
    width: Option<f64>,
    theme: &WaosTheme,
    actions: &RowActions,
) -> WidgetRef {
    let corners = BorderRadiusGeometry::circular(16.0);
    let icon = package_icon_hero(
        &pkg.id,
        app_icon_squircle(
            &pkg.name,
            &pkg.id,
            pkg.icon_bytes.clone(),
            48.0,
            false,
            theme,
        ),
    );

    let kicker = match pkg.state {
        PackageInstallState::Installed { updatable: true } => "UPDATE AVAILABLE",
        PackageInstallState::Installed { updatable: false } => "INSTALLED",
        _ => "FEATURED APP",
    };

    let description = pkg
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| pkg.id.clone());

    let footer_meta = match (&pkg.version, &pkg.source_spec) {
        (Some(v), Some(spec)) => format!("v{v} · {}", describe_source(spec).title),
        (Some(v), None) => format!("v{v}"),
        (None, Some(spec)) => describe_source(spec).title,
        (None, None) => pkg.id.clone(),
    };

    let tap_id = pkg.id.clone();
    let on_select = actions.on_select_package.clone();
    let header_area = PressableScale::new(
        Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 12.0, 14.0, 12.0)).child(
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Start)
                .spacing(8.0)
                .children([
                    Text::new(kicker)
                        .style(
                            TextStyle::new()
                                .font_size(10.0)
                                .font_weight(FontWeight::W700)
                                .letter_spacing(0.5)
                                .color(theme.accent),
                        )
                        .into_widget(),
                    Row::new()
                        .cross_axis_alignment(CrossAxisAlignment::Start)
                        .spacing(12.0)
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
                                                    .font_size(15.0)
                                                    .font_weight(FontWeight::W600)
                                                    .letter_spacing(-0.15)
                                                    .color(theme.text_primary),
                                            )
                                            .into_widget(),
                                        Text::new(description)
                                            .max_lines(2)
                                            .overflow(TextOverflow::Ellipsis)
                                            .style(
                                                TextStyle::new()
                                                    .font_size(12.0)
                                                    .letter_spacing(0.0)
                                                    .color(theme.text_secondary),
                                            )
                                            .into_widget(),
                                    ]),
                            )
                            .into_widget(),
                        ])
                        .into_widget(),
                ]),
        ),
        Listener::new(move |app| on_select(app, tap_id.clone())),
    )
    .pressed_scale(0.98)
    .into_widget();

    let cta = package_action_controls(
        pkg,
        false,
        theme,
        actions.on_install.clone(),
        actions.on_uninstall.clone(),
        actions.on_open_app.clone(),
        Some(actions.on_select_package.clone()),
    );

    let footer = Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 9.0, 12.0, 10.0))
        .child(
            Row::new()
                .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(10.0)
                .children([
                    Expanded::new(
                        Text::new(footer_meta)
                            .max_lines(1)
                            .overflow(TextOverflow::Ellipsis)
                            .style(
                                TextStyle::new()
                                    .font_size(11.5)
                                    .letter_spacing(0.0)
                                    .color(theme.text_tertiary),
                            ),
                    )
                    .into_widget(),
                    cta,
                ]),
        )
        .into_widget();

    let shadow = BoxShadow::new(
        Color::from_argb(16, 0, 0, 0),
        Offset::new(0.0, 2.0),
        8.0,
        0.0,
        BlurStyle::Normal,
    );

    let card = DecoratedBox::new(
        ShapeDecoration::new(RoundedSuperellipseBorder::new(
            BorderSide::NONE,
            Some(corners),
        ))
        .shadows(vec![shadow]),
    )
    .child(
        ClipRSuperellipse::new().border_radius(corners).child(
            DecoratedBox::new(BoxDecoration::new().color(theme.surface_elevated)).child(
                DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
                    BorderSide::new(
                        theme.divider,
                        0.5,
                        BorderStyle::Solid,
                        BorderSide::STROKE_ALIGN_INSIDE,
                    ),
                    Some(corners),
                )))
                .position(DecorationPosition::Foreground)
                .child(
                    Column::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .children([
                            header_area,
                            Padding::new(EdgeInsetsGeometry::from_ltrb(14.0, 0.0, 14.0, 0.0))
                                .child(hairline(theme))
                                .into_widget(),
                            footer,
                        ]),
                ),
            ),
        ),
    );

    match width {
        Some(w) => SizedBox::new().width(w).child(card).into_widget(),
        None => card.into_widget(),
    }
}
