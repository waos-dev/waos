//! Shared responsive Cupertino icon grid and app tile shared across Desktop, Tablet, and Phone.
//!
//! Uses Waft's native `CustomScrollView` + `CupertinoScrollbar` for authentic platform scroll
//! physics, `MouseRegion` + `GestureDetector` for hover/click/right-click/long-press, and
//! `CupertinoActionSheet` (`ShowCupertinoModalPopup`) for contextual per-app actions.

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use waft::{
    AnimatedScale, App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BuildContext,
    Center, Column, CrossAxisAlignment, Curves, DecoratedBox, EdgeInsetsGeometry, Expanded,
    FontWeight, GestureDetector, GlobalKey, Handle, IntoWidget, KeyRef, KeyedSubtree,
    LayoutBuilder, Listener, MainAxisSize, MouseRegion, Navigator, Padding, Row, SizedBox,
    SliverChildListDelegate, SliverList, SliverPadding, State, StateData, StatefulWidget,
    StatelessWidget, Text, TextAlign, TextOverflow, TextStyle, ValueChanged, ValueKey, WidgetRef,
};
use waft_cupertino::{
    CupertinoActionSheet, CupertinoActionSheetAction, CupertinoButton, CupertinoButtonSize,
    K_CUPERTINO_MODAL_BARRIER_COLOR, ShowCupertinoModalPopup,
};
use waft_services::SystemMouseCursors;

use crate::logic::launcher::{AppRowModel, AppRowState, grid_columns};
use crate::ui::components::{
    RADIUS_TILE, WaosScrollView, WaosTheme, app_icon_squircle_with_status,
};

/// Callback reporting the responsive column count computed during layout.
pub type ColumnsCallback = Rc<dyn Fn(usize)>;

/// Scrollable responsive grid of WaOS app icons.
pub struct AppGrid {
    pub rows: Vec<AppRowModel>,
    /// Compact phone proportions (4 columns, 60pt icons) vs desktop/tablet (3..=7 columns, 64pt).
    pub compact: bool,
    pub selected_index: Option<usize>,
    /// Optional `GlobalKey` attached to the selected tile so keyboard navigation can scroll it
    /// into view via `Scrollable::ensure_visible`.
    pub selected_key: Option<GlobalKey>,
    pub is_filtered: bool,
    pub on_open: ValueChanged<String>,
    pub on_stop: ValueChanged<String>,
    pub on_remove: ValueChanged<String>,
    /// Primary CTA in the empty grid state (opens the Packages store).
    pub on_get_apps: Option<Listener>,
    pub on_columns_measured: Option<ColumnsCallback>,
}

impl fmt::Debug for AppGrid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppGrid")
            .field("count", &self.rows.len())
            .field("compact", &self.compact)
            .field("selected_index", &self.selected_index)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for AppGrid {
    fn build(&self, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        if self.rows.is_empty() {
            return empty_grid_state(&theme, self.is_filtered, self.on_get_apps.clone());
        }

        let rows = self.rows.clone();
        let compact = self.compact;
        let selected_index = self.selected_index;
        let selected_key = self.selected_key.clone();
        let on_open = self.on_open.clone();
        let on_stop = self.on_stop.clone();
        let on_remove = self.on_remove.clone();
        let on_columns = self.on_columns_measured.clone();

        LayoutBuilder::new(move |_app, _ctx, constraints| {
            let side_padding = if compact { 18.0 } else { 24.0 };
            let usable = (constraints.max_width - side_padding * 2.0).max(240.0);
            let cols = grid_columns(usable, compact);
            if let Some(cb) = &on_columns {
                cb(cols);
            }

            let row_gap = if compact { 18.0 } else { 12.0 };
            let col_gap = if compact { 8.0 } else { 10.0 };
            let icon_size = if compact { 60.0 } else { 64.0 };

            let mut sliver_rows: Vec<WidgetRef> = Vec::new();
            for (row_idx, chunk) in rows.chunks(cols).enumerate() {
                let mut cells: Vec<WidgetRef> = Vec::with_capacity(cols);
                for (col_idx, item) in chunk.iter().enumerate() {
                    let flat_idx = row_idx * cols + col_idx;
                    let is_selected = selected_index == Some(flat_idx);
                    let tile = AppTile {
                        key: ValueKey::new(item.id.clone()).into(),
                        row: item.clone(),
                        icon_size,
                        compact,
                        selected: is_selected,
                        on_open: on_open.clone(),
                        on_stop: on_stop.clone(),
                        on_remove: on_remove.clone(),
                    }
                    .into_widget();
                    let cell = if is_selected && let Some(gkey) = selected_key.clone() {
                        KeyedSubtree::new(tile).key(gkey.into()).into_widget()
                    } else {
                        tile
                    };
                    cells.push(Expanded::new(cell).into_widget());
                }
                while cells.len() < cols {
                    cells.push(Expanded::new(SizedBox::new().into_widget()).into_widget());
                }

                let bottom_pad = if (row_idx + 1) * cols < rows.len() {
                    row_gap
                } else {
                    0.0
                };
                sliver_rows.push(
                    Padding::new(EdgeInsetsGeometry::only(0.0, 0.0, bottom_pad, 0.0))
                        .child(
                            Row::new()
                                .cross_axis_alignment(CrossAxisAlignment::Start)
                                .spacing(col_gap)
                                .children(cells),
                        )
                        .into_widget(),
                );
            }

            WaosScrollView::new([SliverPadding::new(EdgeInsetsGeometry::from_ltrb(
                side_padding,
                16.0,
                side_padding,
                24.0,
            ))
            .sliver(SliverList::new(Rc::new(SliverChildListDelegate::new(
                sliver_rows,
            ))))
            .into_widget()])
            .into_widget()
        })
        .into_widget()
    }
}

fn empty_grid_state(
    theme: &WaosTheme,
    is_filtered: bool,
    on_get_apps: Option<Listener>,
) -> WidgetRef {
    let mut children: Vec<WidgetRef> = vec![
        Text::new(if is_filtered {
            "No matching apps"
        } else {
            "No apps installed yet"
        })
        .style(
            TextStyle::new()
                .font_size(15.0)
                .font_weight(FontWeight::W600)
                .letter_spacing(0.0)
                .color(theme.text_primary),
        )
        .text_align(TextAlign::Center)
        .into_widget(),
        Text::new(if is_filtered {
            "Try a different search term."
        } else {
            "Browse the package store to install apps and command-line tools."
        })
        .style(
            TextStyle::new()
                .font_size(12.5)
                .letter_spacing(0.0)
                .color(theme.text_secondary),
        )
        .text_align(TextAlign::Center)
        .into_widget(),
    ];

    if !is_filtered && let Some(on_get) = on_get_apps {
        children.push(
            Padding::new(EdgeInsetsGeometry::only(10.0, 0.0, 0.0, 0.0))
                .child(
                    CupertinoButton::filled(
                        Text::new("Get Apps")
                            .style(
                                TextStyle::new()
                                    .font_size(13.0)
                                    .font_weight(FontWeight::W600)
                                    .letter_spacing(0.0),
                            )
                            .into_widget(),
                        Some(on_get),
                    )
                    .size_style(CupertinoButtonSize::Small),
                )
                .into_widget(),
        );
    }

    Center::new()
        .child(
            Padding::new(EdgeInsetsGeometry::all(24.0)).child(
                Column::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(6.0)
                    .children(children),
            ),
        )
        .into_widget()
}

/// Interactive app icon tile with native mouse hover highlight, keyboard selection ring, left-click
/// launch/focus, and right-click / long-press Cupertino action sheet.
pub struct AppTile {
    pub key: KeyRef,
    pub row: AppRowModel,
    pub icon_size: f64,
    pub compact: bool,
    pub selected: bool,
    pub on_open: ValueChanged<String>,
    pub on_stop: ValueChanged<String>,
    pub on_remove: ValueChanged<String>,
}

impl fmt::Debug for AppTile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppTile")
            .field("id", &self.row.id)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for AppTile {
    type State = AppTileState;

    fn key(&self) -> Option<&KeyRef> {
        Some(&self.key)
    }

    fn create_state(&self) -> AppTileState {
        AppTileState {
            state: StateData::new(),
            hovered: false,
            pressed: false,
        }
    }
}

pub struct AppTileState {
    state: StateData<AppTile>,
    hovered: bool,
    pressed: bool,
}

impl State for AppTileState {
    type Widget = AppTile;
    waft::state_accessors!();

    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let theme = WaosTheme::from_context(app, context);
        let (hovered, pressed) = {
            let st = app.get(self);
            (st.hovered, st.pressed)
        };
        let w = self.widget(app);
        let row = w.row.clone();
        let icon_size = w.icon_size;
        let compact = w.compact;
        let selected = w.selected;
        let on_open = w.on_open.clone();
        let on_stop = w.on_stop.clone();
        let on_remove = w.on_remove.clone();

        let running = row.state == AppRowState::Running;
        let launching = row.state == AppRowState::Launching;
        let icon = app_icon_squircle_with_status(
            &row.name,
            &row.id,
            row.icon_bytes.clone(),
            icon_size,
            running,
            launching,
            &theme,
        );

        let name_label = Text::new(row.name.clone())
            .style(
                TextStyle::new()
                    .font_size(if compact { 11.5 } else { 12.5 })
                    .font_weight(FontWeight::W500)
                    .letter_spacing(0.0)
                    .color(theme.text_primary),
            )
            .text_align(TextAlign::Center)
            .max_lines(1)
            .overflow(TextOverflow::Ellipsis)
            .into_widget();

        let mut decoration =
            BoxDecoration::new().border_radius(BorderRadius::circular(RADIUS_TILE));
        if selected {
            decoration = decoration.color(theme.selection_fill).border(Border::all(
                theme.accent,
                1.5,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            ));
        } else if hovered {
            decoration = decoration.color(theme.hover_fill);
        }

        let tile_pad = if compact {
            EdgeInsetsGeometry::symmetric(8.0, 2.0)
        } else {
            EdgeInsetsGeometry::symmetric(10.0, 6.0)
        };
        let content = DecoratedBox::new(decoration).child(
            Padding::new(tile_pad).child(
                Column::new()
                    .main_axis_size(MainAxisSize::Min)
                    .cross_axis_alignment(CrossAxisAlignment::Center)
                    .spacing(6.0)
                    .children([icon, name_label]),
            ),
        );

        let open_id = row.id.clone();
        let tap_open = on_open.clone();

        let secondary_row = row.clone();
        let secondary_open = on_open.clone();
        let secondary_stop = on_stop.clone();
        let secondary_remove = on_remove.clone();

        let long_row = row;
        let long_open = on_open;
        let long_stop = on_stop;
        let long_remove = on_remove;

        let gesture = GestureDetector::new()
            .on_tap_down(Rc::new(move |app, _| {
                if !app.get(self).pressed {
                    self.set_state(app, |s| s.pressed = true);
                }
            }))
            .on_tap_up(Rc::new(move |app, _| {
                if app.get(self).pressed {
                    self.set_state(app, |s| s.pressed = false);
                }
            }))
            .on_tap_cancel(Listener::new(move |app| {
                if app.get(self).pressed {
                    self.set_state(app, |s| s.pressed = false);
                }
            }))
            .on_tap(Listener::new(move |app| {
                tap_open(app, open_id.clone());
            }))
            .on_secondary_tap(Listener::new(move |app| {
                show_app_actions(
                    app,
                    context,
                    secondary_row.clone(),
                    secondary_open.clone(),
                    secondary_stop.clone(),
                    secondary_remove.clone(),
                );
            }))
            .on_long_press(Listener::new(move |app| {
                show_app_actions(
                    app,
                    context,
                    long_row.clone(),
                    long_open.clone(),
                    long_stop.clone(),
                    long_remove.clone(),
                );
            }))
            .child(
                AnimatedScale::new(if pressed { 0.94 } else { 1.0 }, Duration::from_millis(120))
                    .curve(Curves::ease_out())
                    .child(content),
            );

        MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .on_enter(Rc::new(move |app, _ev| {
                self.set_state(app, |s| s.hovered = true);
            }))
            .on_exit(Rc::new(move |app, _ev| {
                self.set_state(app, |s| s.hovered = false);
            }))
            .child(gesture)
            .into_widget()
    }
}

/// Presents a native [`CupertinoActionSheet`] with contextual actions for one app (`Open / Focus`,
/// `Stop`, `Remove`).
pub fn show_app_actions(
    app: &mut App,
    context: BuildContext,
    row: AppRowModel,
    on_open: ValueChanged<String>,
    on_stop: ValueChanged<String>,
    on_remove: ValueChanged<String>,
) {
    let builder = Rc::new(move |_app: &mut App, sheet_ctx: BuildContext| {
        let mut actions: Vec<WidgetRef> = Vec::new();

        let open_label = if row.state == AppRowState::Running {
            "Focus Window"
        } else {
            "Open"
        };
        let open_id = row.id.clone();
        let open_cb = on_open.clone();
        actions.push(
            CupertinoActionSheetAction::new(
                Listener::new(move |app| {
                    Navigator::pop(app, sheet_ctx, None);
                    open_cb(app, open_id.clone());
                }),
                Text::new(open_label),
            )
            .is_default_action(true)
            .into_widget(),
        );

        if row.state == AppRowState::Running {
            let stop_id = row.id.clone();
            let stop_cb = on_stop.clone();
            actions.push(
                CupertinoActionSheetAction::new(
                    Listener::new(move |app| {
                        Navigator::pop(app, sheet_ctx, None);
                        stop_cb(app, stop_id.clone());
                    }),
                    Text::new("Stop App"),
                )
                .into_widget(),
            );
        }

        let remove_id = row.id.clone();
        let remove_cb = on_remove.clone();
        actions.push(
            CupertinoActionSheetAction::new(
                Listener::new(move |app| {
                    Navigator::pop(app, sheet_ctx, None);
                    remove_cb(app, remove_id.clone());
                }),
                Text::new("Remove from WaOS"),
            )
            .is_destructive_action(true)
            .into_widget(),
        );

        let cancel = CupertinoActionSheetAction::new(
            Listener::new(move |app| {
                Navigator::pop(app, sheet_ctx, None);
            }),
            Text::new("Cancel"),
        );

        CupertinoActionSheet::new()
            .title(Text::new(row.name.clone()))
            .message(Text::new(row.source_label.clone()))
            .actions(actions)
            .cancel_button(cancel)
            .into_widget()
    });

    let _closed = ShowCupertinoModalPopup::new(builder)
        .barrier_color(K_CUPERTINO_MODAL_BARRIER_COLOR)
        .semantics_dismissible(true)
        .show(app, context);
}
