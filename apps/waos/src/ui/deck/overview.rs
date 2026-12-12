//! Adaptive multi-column Safari Card Overview grid with native `Dismissible` swipe-to-close.

use std::rc::Rc;
use std::sync::Arc;

use waft::{
    AlignmentGeometry, BlurStyle, BorderRadiusGeometry, BorderSide, BorderStyle, BoxDecoration,
    BoxFit, BoxShadow, Center, Clip, ClipRSuperellipse, Color, Column, CompositionLayerView,
    CrossAxisAlignment, CustomScrollView, DecoratedBox, DecorationPosition, DismissDirection,
    Dismissible, EdgeInsets, EdgeInsetsGeometry, Expanded, FittedBox, FontWeight, GestureDetector,
    HitTestBehavior, Icon, IgnorePointer, IntoWidget, LayoutBuilder, Listener, MainAxisAlignment,
    MouseRegion, Offset, Padding, RoundedSuperellipseBorder, Row, SafeArea, ShapeDecoration,
    SizedBox, SliverChildListDelegate, SliverList, SliverPadding, Text, TextOverflow, TextStyle,
    ValueKey, WidgetRef,
};
use waft_cupertino::{CupertinoButton, CupertinoIcons, CupertinoScrollbar};
use waft_services::SystemMouseCursors;

use crate::logic::deck::{DECK_BAR_HEIGHT, DeckPage, TabEntry, overview_columns};
use crate::state::guest_views::GuestViewHandle;
use crate::ui::components::{RADIUS_CARD, WaosTheme, app_icon_squircle};

use super::{DeckView, PageCallback, ViewIdCallback, bar_icon_button, icon_for_app, top_hairline};

pub(super) fn build_overview_layer(w: &DeckView, theme: &WaosTheme) -> WidgetRef {
    let tabs = w.tabs.clone();
    let launcher = w.launcher.clone();
    let active = w.deck.active;
    let on_select = w.on_select_page.clone();
    let on_close = w.on_close_tab.clone();
    let theme_copy = *theme;

    let grid = LayoutBuilder::new(move |_app, _ctx, constraints| {
        const SIDE_PAD: f64 = 16.0;
        const GAP: f64 = 14.0;
        let usable = (constraints.max_width - SIDE_PAD * 2.0).max(200.0);
        let cols = overview_columns(constraints.max_width);
        let card_width =
            ((usable - GAP * (cols.saturating_sub(1) as f64)) / cols as f64).max(120.0);
        let card_height = (card_width * 1.32).clamp(190.0, 290.0);

        let mut rows: Vec<WidgetRef> = Vec::new();
        for (row_idx, chunk) in tabs.chunks(cols).enumerate() {
            let mut cells: Vec<WidgetRef> = Vec::with_capacity(cols);
            for (entry, handle) in chunk {
                let is_current = active == DeckPage::Tab(entry.view_id);
                let icon_bytes = icon_for_app(&launcher, &entry.app_id);
                cells.push(
                    Expanded::new(build_overview_card(
                        entry,
                        icon_bytes,
                        handle.as_ref(),
                        is_current,
                        card_height,
                        &theme_copy,
                        on_select.clone(),
                        on_close.clone(),
                    ))
                    .into_widget(),
                );
            }
            while cells.len() < cols {
                cells.push(Expanded::new(SizedBox::new().into_widget()).into_widget());
            }

            let bottom_pad = if (row_idx + 1) * cols < tabs.len() {
                GAP
            } else {
                0.0
            };
            rows.push(
                Padding::new(EdgeInsetsGeometry::only(0.0, 0.0, bottom_pad, 0.0))
                    .child(
                        Row::new()
                            .cross_axis_alignment(CrossAxisAlignment::Start)
                            .spacing(GAP)
                            .children(cells),
                    )
                    .into_widget(),
            );
        }

        let scroll = CustomScrollView::new().slivers(vec![
            SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
                SIDE_PAD, 18.0, SIDE_PAD, 18.0,
            ))
            .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(rows))))
            .into_widget(),
        ]);
        SafeArea::new(CupertinoScrollbar::new(scroll))
            .bottom(false)
            .into_widget()
    });

    let on_home = w.on_select_page.clone();
    let add_tab_btn = bar_icon_button(
        CupertinoIcons::add(),
        22.0,
        theme,
        Listener::new(move |app| (on_home)(app, DeckPage::Home)),
    );

    let done_btn = CupertinoButton::new(
        Text::new("Done")
            .style(
                TextStyle::new()
                    .color(theme.accent)
                    .font_size(15.0)
                    .font_weight(FontWeight::W600)
                    .letter_spacing(0.0),
            )
            .into_widget(),
        Some(w.on_close_overview.clone()),
    )
    .padding(EdgeInsets::symmetric(6.0, 8.0));

    let count_label = Text::new(if w.deck.tabs.len() == 1 {
        "1 Tab".to_owned()
    } else {
        format!("{} Tabs", w.deck.tabs.len())
    })
    .style(
        TextStyle::new()
            .color(theme.text_secondary)
            .font_size(13.0)
            .font_weight(FontWeight::W500)
            .letter_spacing(0.0),
    );

    let toolbar = DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.surface)
            .border(top_hairline(theme)),
    )
    .child(
        SafeArea::new(
            SizedBox::new().height(DECK_BAR_HEIGHT).child(
                Padding::new(EdgeInsets::symmetric(10.0, 14.0)).child(
                    Row::new()
                        .main_axis_alignment(MainAxisAlignment::SpaceBetween)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .children([
                            add_tab_btn,
                            count_label.into_widget(),
                            done_btn.into_widget(),
                        ]),
                ),
            ),
        )
        .top(false),
    );

    DecoratedBox::new(BoxDecoration::new().color(theme.overview_bg))
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children([Expanded::new(grid).into_widget(), toolbar.into_widget()]),
        )
        .into_widget()
}

#[allow(clippy::too_many_arguments)]
fn build_overview_card(
    entry: &TabEntry,
    icon_bytes: Option<Arc<[u8]>>,
    handle: Option<&GuestViewHandle>,
    is_current: bool,
    height: f64,
    theme: &WaosTheme,
    on_select: PageCallback,
    on_close: ViewIdCallback,
) -> WidgetRef {
    let view_id = entry.view_id;

    let close_cb = on_close.clone();
    let close_btn = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .behavior(HitTestBehavior::Opaque)
                .on_tap(Listener::new(move |app| (close_cb)(app, view_id)))
                .child(
                    SizedBox::new().width(24.0).height(24.0).child(
                        Center::new().child(
                            Icon::new(Some(CupertinoIcons::xmark_circle_fill()))
                                .size(18.0)
                                .color(theme.text_tertiary),
                        ),
                    ),
                ),
        )
        .into_widget();

    let header = Padding::new(EdgeInsets::from_ltrb(10.0, 6.0, 6.0, 6.0)).child(
        Row::new()
            .cross_axis_alignment(CrossAxisAlignment::Center)
            .spacing(6.0)
            .children([
                app_icon_squircle(
                    entry.display_title(),
                    &entry.app_id,
                    icon_bytes,
                    18.0,
                    false,
                    theme,
                ),
                Expanded::new(
                    Text::new(entry.display_title())
                        .style(
                            TextStyle::new()
                                .color(theme.text_primary)
                                .font_size(12.5)
                                .font_weight(FontWeight::W500)
                                .letter_spacing(0.0),
                        )
                        .max_lines(1)
                        .overflow(TextOverflow::Ellipsis),
                )
                .into_widget(),
                close_btn,
            ]),
    );

    let preview_content = match handle {
        Some(h) => {
            // Lay the guest composition layer out at its full logical page size and uniformly
            // scale it down to fit the card width (`BoxFit::Cover`, top-aligned) via `FittedBox`'s
            // composited `TransformLayer` instead of cropping the surface 1:1.
            let (page_w, page_h) = {
                let m = h.metrics.lock().unwrap_or_else(|p| p.into_inner());
                let scale = m.scale.max(1.0);
                (
                    (f64::from(m.width.max(1)) / scale).max(1.0),
                    (f64::from(m.height.max(1)) / scale).max(1.0),
                )
            };
            IgnorePointer::new()
                .ignoring(true)
                .child(
                    FittedBox::new()
                        .fit(BoxFit::Cover)
                        .alignment(AlignmentGeometry::TOP_CENTER)
                        .clip_behavior(Clip::HardEdge)
                        .child(
                            SizedBox::new()
                                .width(page_w)
                                .height(page_h)
                                .child(CompositionLayerView::new(h.layer.clone())),
                        ),
                )
                .into_widget()
        }
        None => DecoratedBox::new(BoxDecoration::new().color(theme.canvas_bg))
            .child(SizedBox::expand())
            .into_widget(),
    };

    let preview = ClipRSuperellipse::new()
        .border_radius(BorderRadiusGeometry::circular(10.0))
        .child(preview_content);

    let card_corners = BorderRadiusGeometry::circular(RADIUS_CARD);
    let border_side = if is_current {
        BorderSide::new(
            theme.accent,
            2.0,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        )
    } else {
        BorderSide::new(
            theme.border,
            0.75,
            BorderStyle::Solid,
            BorderSide::STROKE_ALIGN_INSIDE,
        )
    };
    let card_shadow = BoxShadow::new(
        Color::from_argb(30, 0, 0, 0),
        Offset::new(0.0, 4.0),
        12.0,
        0.0,
        BlurStyle::Normal,
    );

    let inner = SizedBox::new().height(height).child(
        DecoratedBox::new(BoxDecoration::new().color(theme.surface)).child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .children([
                    header.into_widget(),
                    Expanded::new(
                        Padding::new(EdgeInsets::from_ltrb(6.0, 0.0, 6.0, 6.0)).child(preview),
                    )
                    .into_widget(),
                ]),
        ),
    );

    let clipped = ClipRSuperellipse::new()
        .border_radius(card_corners)
        .child(inner);
    let rimmed = DecoratedBox::new(ShapeDecoration::new(RoundedSuperellipseBorder::new(
        border_side,
        Some(card_corners),
    )))
    .position(DecorationPosition::Foreground)
    .child(clipped);
    let shadowed = DecoratedBox::new(
        ShapeDecoration::new(RoundedSuperellipseBorder::new(
            BorderSide::NONE,
            Some(card_corners),
        ))
        .shadows(vec![card_shadow]),
    )
    .child(rimmed);

    let tappable = MouseRegion::new()
        .cursor(SystemMouseCursors::CLICK.into())
        .child(
            GestureDetector::new()
                .on_tap(Listener::new(move |app| {
                    (on_select)(app, DeckPage::Tab(view_id));
                }))
                .child(shadowed),
        );

    Dismissible::new(ValueKey::new(view_id.0).into(), tappable)
        .direction(DismissDirection::Horizontal)
        .resize_duration(None)
        .on_dismissed(move |app, _dir| {
            (on_close)(app, view_id);
        })
        .into_widget()
}
