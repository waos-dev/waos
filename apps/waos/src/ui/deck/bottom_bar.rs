//! Safari-style bottom bar: search pill on Home and interactive draggable app capsule on a Tab.

use std::rc::Rc;

use waft::{
    BlurStyle, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BoxShadow, Center,
    Color, CrossAxisAlignment, DecoratedBox, EdgeInsets, EdgeInsetsGeometry, Expanded, FontWeight,
    GestureDetector, Handle, HitTestBehavior, IntoWidget, Listener, MainAxisSize, Offset, Padding,
    Row, SafeArea, SizedBox, State, Text, TextAlign, TextOverflow, TextStyle, Transform, WidgetRef,
};
use waft_cupertino::{CupertinoIcons, CupertinoSearchTextField};

use crate::logic::deck::{
    DECK_BAR_HEIGHT, DeckPage, TabEntry, damp_pill_drag, resolve_horizontal_swipe,
    should_open_overview_from_drag,
};
use crate::ui::components::{WaosTheme, app_icon_squircle};

use super::{
    DeckView, DeckViewState, MAX_PILL_PULL_UP, bar_icon_button, icon_for_app, top_hairline,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_bottom_bar(
    w: &DeckView,
    theme: &WaosTheme,
    state_handle: Handle<DeckViewState>,
    search_controller: waft::TextEditingControllerRef,
    pill_drag_dx: f64,
    pill_drag_dy: f64,
    keyboard_bottom: f64,
) -> WidgetRef {
    let bar_content = match w.deck.active_tab() {
        None => build_home_bar(w, theme, search_controller),
        Some(tab) => build_tab_bar(w, tab, theme, state_handle, pill_drag_dx, pill_drag_dy),
    };

    let bar_body = SizedBox::new()
        .height(DECK_BAR_HEIGHT)
        .child(Padding::new(EdgeInsets::symmetric(10.0, 14.0)).child(bar_content));

    // `MediaQuery.padding` already subtracts `view_insets` (`clear_of(view_padding, view_insets)`),
    // so `SafeArea` automatically yields to the keyboard while keeping the widget tree shape
    // constant across keyboard transitions (preserving focus on `CupertinoSearchTextField`).
    let inset_bar = Padding::new(EdgeInsets::from_ltrb(0.0, 0.0, 0.0, keyboard_bottom))
        .child(SafeArea::new(bar_body).top(false))
        .into_widget();

    DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.surface)
            .border(top_hairline(theme)),
    )
    .child(inset_bar)
    .into_widget()
}

fn build_home_bar(
    w: &DeckView,
    theme: &WaosTheme,
    search_controller: waft::TextEditingControllerRef,
) -> WidgetRef {
    let search = Expanded::new(
        SizedBox::new().height(36.0).child(
            CupertinoSearchTextField::new()
                .controller(search_controller)
                .placeholder("Search")
                .style(
                    TextStyle::new()
                        .font_size(14.5)
                        .letter_spacing(0.0)
                        .color(theme.text_primary),
                )
                .placeholder_style(
                    TextStyle::new()
                        .font_size(14.5)
                        .letter_spacing(0.0)
                        .color(theme.text_secondary),
                )
                .item_size(16.0)
                .border_radius(BorderRadius::circular(18.0))
                .padding(EdgeInsetsGeometry::from_ltrb(6.0, 7.0, 8.0, 7.0))
                .prefix_insets(EdgeInsetsGeometry::from_ltrb(10.0, 0.0, 2.0, 0.0))
                .suffix_insets(EdgeInsetsGeometry::from_ltrb(0.0, 0.0, 8.0, 0.0)),
        ),
    )
    .into_widget();

    let mut row_items: Vec<WidgetRef> = vec![search];
    if !w.deck.tabs.is_empty() {
        row_items.push(bar_icon_button(
            CupertinoIcons::square_on_square(),
            21.0,
            theme,
            w.on_open_overview.clone(),
        ));
    }

    Row::new()
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(8.0)
        .children(row_items)
        .into_widget()
}

fn build_tab_bar(
    w: &DeckView,
    tab: &TabEntry,
    theme: &WaosTheme,
    state_handle: Handle<DeckViewState>,
    pill_drag_dx: f64,
    pill_drag_dy: f64,
) -> WidgetRef {
    let on_home_cb = w.on_select_page.clone();
    let home_btn = bar_icon_button(
        CupertinoIcons::square_grid_2x2(),
        20.0,
        theme,
        Listener::new(move |app| (on_home_cb)(app, DeckPage::Home)),
    );

    let tabs_btn = bar_icon_button(
        CupertinoIcons::square_on_square(),
        21.0,
        theme,
        w.on_open_overview.clone(),
    );

    let strip_index = w.deck.active_strip_index();
    let at_leading = strip_index == 0;
    let at_trailing = strip_index + 1 >= w.deck.strip_len();

    let step_cb = w.on_step_strip.clone();
    let overview_up = w.on_open_overview.clone();
    let overview_tap = w.on_open_overview.clone();

    let capsule_shadow = BoxShadow::new(
        Color::from_argb(24, 0, 0, 0),
        Offset::new(0.0, 1.5),
        6.0,
        0.0,
        BlurStyle::Normal,
    );

    let capsule = DecoratedBox::new(
        BoxDecoration::new()
            .color(theme.pill_bg)
            .border_radius(BorderRadius::circular(19.0))
            .border(Border::all(
                theme.border,
                0.75,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            ))
            .box_shadow(vec![capsule_shadow]),
    )
    .child(
        SizedBox::new().height(38.0).child(
            Padding::new(EdgeInsets::symmetric(0.0, 14.0)).child(
                Center::new().child(
                    Row::new()
                        .main_axis_size(MainAxisSize::Min)
                        .cross_axis_alignment(CrossAxisAlignment::Center)
                        .spacing(7.0)
                        .children([
                            app_icon_squircle(
                                tab.display_title(),
                                &tab.app_id,
                                icon_for_app(&w.launcher, &tab.app_id),
                                18.0,
                                false,
                                theme,
                            ),
                            waft::Flexible::new(
                                Text::new(tab.display_title())
                                    .style(
                                        TextStyle::new()
                                            .color(theme.text_primary)
                                            .font_size(13.5)
                                            .font_weight(FontWeight::W500)
                                            .letter_spacing(0.0),
                                    )
                                    .text_align(TextAlign::Center)
                                    .max_lines(1)
                                    .overflow(TextOverflow::Ellipsis),
                            )
                            .into_widget(),
                        ]),
                ),
            ),
        ),
    );

    let translated_capsule =
        Transform::translate(Offset::new(pill_drag_dx, pill_drag_dy)).child(capsule);

    let title_pill = GestureDetector::new()
        .behavior(HitTestBehavior::Opaque)
        .on_tap(overview_tap)
        .on_horizontal_drag_update(Rc::new(move |app, details| {
            let next_raw = app.get(state_handle).pill_drag_dx + details.delta.dx();
            let damped = damp_pill_drag(next_raw, at_leading, at_trailing);
            state_handle.set_state(app, |s| s.pill_drag_dx = damped);
        }))
        .on_horizontal_drag_end(Rc::new(move |app, details| {
            let dx = app.get(state_handle).pill_drag_dx;
            state_handle.reset_pill_drag(app);
            let step = resolve_horizontal_swipe(dx, details.velocity.pixels_per_second.dx());
            if step != 0 {
                (step_cb)(app, step);
            }
        }))
        .on_horizontal_drag_cancel(Listener::new(move |app| {
            state_handle.reset_pill_drag(app);
        }))
        .on_vertical_drag_update(Rc::new(move |app, details| {
            let next = (app.get(state_handle).pill_drag_dy + details.delta.dy())
                .clamp(-MAX_PILL_PULL_UP, 0.0);
            state_handle.set_state(app, |s| s.pill_drag_dy = next);
        }))
        .on_vertical_drag_end(Rc::new(move |app, details| {
            let dy = app.get(state_handle).pill_drag_dy;
            state_handle.reset_pill_drag(app);
            if should_open_overview_from_drag(dy, details.velocity.pixels_per_second.dy()) {
                overview_up.call(app);
            }
        }))
        .on_vertical_drag_cancel(Listener::new(move |app| {
            state_handle.reset_pill_drag(app);
        }))
        .child(translated_capsule);

    Row::new()
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .spacing(8.0)
        .children([home_btn, Expanded::new(title_pill).into_widget(), tabs_btn])
        .into_widget()
}
