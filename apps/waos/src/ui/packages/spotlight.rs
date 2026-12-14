//! App Store-style Spotlight shelf for GUI applications:
//! - On compact/phone widths: snap-to-card `PageView` (`viewport_fraction: 0.84`, `pad_ends: false`)
//!   with animated pill page indicator dots and hidden scrollbars.
//! - On desktop/tablet widths: a grid of `spotlight_columns` equal cards filling the row, so the
//!   shelf never ends in dead space.
//! - Each card pairs a `Hero`-wrapped icon (smooth flight into `PackageDetailPage`) with
//!   `PressableScale` tactile press feedback.

use std::fmt;
use std::time::Duration;

use waft::{
    AnimatedContainer, App, BlurStyle, BorderRadius, BorderRadiusGeometry, BorderSide, BorderStyle,
    BoxDecoration, BoxShadow, BuildContext, Center, Clip, ClipRSuperellipse, Color, Column,
    CrossAxisAlignment, Curves, DecoratedBox, DecorationPosition, EdgeInsetsGeometry, Expanded,
    FontWeight, Handle, IntoWidget, LayoutBuilder, Listener, MainAxisAlignment, MainAxisSize,
    Offset, Padding, PageController, PageView, Ref, RoundedSuperellipseBorder, Row,
    ScrollBehaviorRef, ScrollControllerLeaf, ShapeDecoration, SizedBox, State, StateData,
    StatefulWidget, Text, TextOverflow, TextStyle, WidgetRef,
};

use crate::logic::sources::{PackageInstallState, StorePackageModel, describe_source};
use crate::ui::components::{PressableScale, WaosTheme, app_icon_squircle};

use super::browse::RowActions;
use super::controls::{hairline, package_action_controls, package_icon_hero};

/// Narrowest a wide Spotlight card gets before the grid drops a column.
const SPOTLIGHT_MIN_CARD_WIDTH: f64 = 280.0;
/// Gap between wide Spotlight cards, across and down.
const SPOTLIGHT_GAP: f64 = 12.0;
/// Inset of the wide Spotlight grid from both screen edges.
const SPOTLIGHT_SIDE_INSET: f64 = 16.0;

/// Builds the responsive Spotlight shelf for featured GUI applications.
pub(super) fn build_spotlight_shelf(
    apps: &[&StorePackageModel],
    wide: bool,
    theme: &WaosTheme,
    no_scrollbars: &ScrollBehaviorRef,
    actions: &RowActions,
) -> WidgetRef {
    if wide {
        return build_spotlight_grid(apps, theme, actions);
    }

    let pages: Vec<WidgetRef> = apps
        .iter()
        .enumerate()
        .map(|(idx, pkg)| {
            let right_pad = if idx + 1 == apps.len() { 16.0 } else { 10.0 };
            Padding::new(EdgeInsetsGeometry::from_ltrb(0.0, 2.0, right_pad, 6.0))
                .child(build_spotlight_card(pkg, theme, actions))
                .into_widget()
        })
        .collect();

    SpotlightPageCarousel {
        pages,
        no_scrollbars: no_scrollbars.clone(),
    }
    .into_widget()
}

/// Cards per row of a wide Spotlight grid: as many `SPOTLIGHT_MIN_CARD_WIDTH` cards as fit in
/// `available_width`, but no more than `app_count`, so the cards always span the whole row.
fn spotlight_columns(available_width: f64, app_count: usize) -> usize {
    let fitting = ((available_width + SPOTLIGHT_GAP) / (SPOTLIGHT_MIN_CARD_WIDTH + SPOTLIGHT_GAP))
        .floor()
        .max(1.0) as usize;
    fitting.min(app_count.max(1))
}

fn build_spotlight_grid(
    apps: &[&StorePackageModel],
    theme: &WaosTheme,
    actions: &RowActions,
) -> WidgetRef {
    let cards: Vec<WidgetRef> = apps
        .iter()
        .map(|pkg| build_spotlight_card(pkg, theme, actions))
        .collect();
    LayoutBuilder::new(move |_app, _context, constraints| {
        let available_width = constraints.max_width - 2.0 * SPOTLIGHT_SIDE_INSET;
        let columns = spotlight_columns(available_width, cards.len());
        let rows: Vec<WidgetRef> = cards
            .chunks(columns)
            .map(|row_cards| spotlight_grid_row(row_cards, columns))
            .collect();
        Padding::new(EdgeInsetsGeometry::from_ltrb(
            SPOTLIGHT_SIDE_INSET,
            4.0,
            SPOTLIGHT_SIDE_INSET,
            6.0,
        ))
        .child(
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .spacing(SPOTLIGHT_GAP)
                .children(rows),
        )
        .into_widget()
    })
    .into_widget()
}

/// One grid row of `columns` equal cells; a short last row keeps its cards' width.
fn spotlight_grid_row(row_cards: &[WidgetRef], columns: usize) -> WidgetRef {
    let cells: Vec<WidgetRef> = (0..columns)
        .map(|idx| {
            let cell = row_cards
                .get(idx)
                .cloned()
                .unwrap_or_else(|| SizedBox::new().into_widget());
            Expanded::new(cell).into_widget()
        })
        .collect();
    Row::new()
        .cross_axis_alignment(CrossAxisAlignment::Start)
        .spacing(SPOTLIGHT_GAP)
        .children(cells)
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

    DecoratedBox::new(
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
    )
    .into_widget()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotlight_columns_fill_the_row_without_exceeding_the_app_count() {
        // iPad landscape (~1100pt usable): three 280pt cards fit.
        assert_eq!(spotlight_columns(1100.0, 6), 3);
        assert_eq!(spotlight_columns(1100.0, 2), 2);
        assert_eq!(spotlight_columns(1100.0, 1), 1);
    }

    #[test]
    fn spotlight_columns_keep_one_column_below_the_minimum_card_width() {
        assert_eq!(spotlight_columns(200.0, 4), 1);
        assert_eq!(spotlight_columns(1100.0, 0), 1);
    }
}
