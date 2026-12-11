//! Pure Waft UI widgets for the Launcher screen.
//!
//! `LauncherPage` renders a [`LauncherModel`] and reports user intents via callbacks. It never
//! touches `tokio`, `waos-boot`, or `host/`, so every interaction is tested directly with Waft's
//! [`WidgetTester`](waft::testing::WidgetTester).

use std::fmt;

use waft::{
    App, Border, BorderRadius, BorderSide, BorderStyle, BoxDecoration, BoxShape, BuildContext,
    Center, Color, Column, CrossAxisAlignment, DecoratedBox, EdgeInsetsGeometry, Expanded,
    FontWeight, IntoWidget, Listener, MainAxisAlignment, MainAxisSize, Padding, Row,
    SingleChildScrollView, SizedBox, StatelessWidget, Text, TextOverflow, TextStyle, ValueChanged,
    WidgetRef,
};
use waft_cupertino::{CupertinoButton, CupertinoButtonSize};

use crate::logic::launcher::{AppRowModel, AppRowState, LauncherModel};

const BG_COLOR: Color = Color::from_argb(255, 24, 24, 27);
const CARD_COLOR: Color = Color::from_argb(255, 36, 36, 40);
const BORDER_COLOR: Color = Color::from_argb(255, 58, 58, 64);
const TEXT_PRIMARY: Color = Color::from_argb(255, 244, 244, 246);
const TEXT_MUTED: Color = Color::from_argb(255, 161, 161, 170);
const DOT_RUNNING: Color = Color::from_argb(255, 52, 211, 153);
const DOT_STOPPED: Color = Color::from_argb(255, 82, 82, 91);
const ACCENT_DANGER: Color = Color::from_argb(255, 248, 113, 113);
const ERROR_BG: Color = Color::from_argb(255, 69, 24, 24);

/// Pure stateless Launcher view driven by [`LauncherModel`] and callbacks.
pub struct LauncherPage {
    pub model: LauncherModel,
    pub on_add_wasm: Listener,
    pub on_launch_or_focus: ValueChanged<String>,
    pub on_stop: ValueChanged<String>,
    pub on_remove: ValueChanged<String>,
    pub on_dismiss_error: Listener,
}

impl fmt::Debug for LauncherPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherPage")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for LauncherPage {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let mut body = Vec::new();
        body.push(header_bar(&self.model, self.on_add_wasm.clone()));
        if let Some(msg) = &self.model.error {
            body.push(error_banner(msg, self.on_dismiss_error.clone()));
        }
        body.push(
            Expanded::new(if self.model.rows.is_empty() {
                empty_state()
            } else {
                app_list(
                    &self.model.rows,
                    &self.on_launch_or_focus,
                    &self.on_stop,
                    &self.on_remove,
                )
            })
            .into_widget(),
        );

        DecoratedBox::new(BoxDecoration::new().color(BG_COLOR))
            .child(
                Padding::new(EdgeInsetsGeometry::all(20.0)).child(
                    Column::new()
                        .cross_axis_alignment(CrossAxisAlignment::Stretch)
                        .spacing(16.0)
                        .children(body),
                ),
            )
            .into_widget()
    }
}

fn header_bar(model: &LauncherModel, on_add_wasm: Listener) -> WidgetRef {
    let add_btn = CupertinoButton::filled(
        Text::new("Add .wasm...")
            .style(
                TextStyle::new()
                    .font_size(13.0)
                    .font_weight(FontWeight::W600),
            )
            .into_widget(),
        Some(on_add_wasm),
    )
    .size_style(CupertinoButtonSize::Small)
    .into_widget();

    Row::new()
        .main_axis_alignment(MainAxisAlignment::SpaceBetween)
        .cross_axis_alignment(CrossAxisAlignment::Center)
        .children([
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Start)
                .main_axis_size(MainAxisSize::Min)
                .spacing(2.0)
                .children([
                    Text::new("WaOS")
                        .style(
                            TextStyle::new()
                                .font_size(22.0)
                                .font_weight(FontWeight::W700)
                                .color(TEXT_PRIMARY),
                        )
                        .into_widget(),
                    Text::new(model.subtitle())
                        .style(TextStyle::new().font_size(12.0).color(TEXT_MUTED))
                        .into_widget(),
                ])
                .into_widget(),
            add_btn,
        ])
        .into_widget()
}

fn error_banner(message: &str, on_dismiss: Listener) -> WidgetRef {
    let dismiss = CupertinoButton::new(
        Text::new("Dismiss")
            .style(TextStyle::new().font_size(12.0).color(ACCENT_DANGER))
            .into_widget(),
        Some(on_dismiss),
    )
    .size_style(CupertinoButtonSize::Small)
    .into_widget();

    DecoratedBox::new(
        BoxDecoration::new()
            .color(ERROR_BG)
            .border_radius(BorderRadius::circular(8.0))
            .border(Border::all(
                ACCENT_DANGER,
                1.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            )),
    )
    .child(
        Padding::new(EdgeInsetsGeometry::symmetric(8.0, 12.0)).child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([
                    Expanded::new(
                        Text::new(message.to_owned())
                            .style(TextStyle::new().font_size(12.0).color(TEXT_PRIMARY))
                            .into_widget(),
                    )
                    .into_widget(),
                    dismiss,
                ]),
        ),
    )
    .into_widget()
}

fn empty_state() -> WidgetRef {
    Center::new()
        .child(
            Column::new()
                .main_axis_size(MainAxisSize::Min)
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(6.0)
                .children([
                    Text::new("No apps registered yet")
                        .style(
                            TextStyle::new()
                                .font_size(15.0)
                                .font_weight(FontWeight::W600)
                                .color(TEXT_PRIMARY),
                        )
                        .into_widget(),
                    Text::new("Click \"Add .wasm...\" to register a WebAssembly app.")
                        .style(TextStyle::new().font_size(13.0).color(TEXT_MUTED))
                        .into_widget(),
                ]),
        )
        .into_widget()
}

fn app_list(
    rows: &[AppRowModel],
    on_launch_or_focus: &ValueChanged<String>,
    on_stop: &ValueChanged<String>,
    on_remove: &ValueChanged<String>,
) -> WidgetRef {
    let cards: Vec<WidgetRef> = rows
        .iter()
        .map(|row| app_row(row, on_launch_or_focus, on_stop, on_remove))
        .collect();
    SingleChildScrollView::new()
        .child(
            Column::new()
                .cross_axis_alignment(CrossAxisAlignment::Stretch)
                .spacing(10.0)
                .children(cards),
        )
        .into_widget()
}

fn app_row(
    row: &AppRowModel,
    on_launch_or_focus: &ValueChanged<String>,
    on_stop: &ValueChanged<String>,
    on_remove: &ValueChanged<String>,
) -> WidgetRef {
    let dot_color = match row.state {
        AppRowState::Running => DOT_RUNNING,
        AppRowState::Stopped | AppRowState::Launching => DOT_STOPPED,
    };

    let dot = SizedBox::new()
        .width(10.0)
        .height(10.0)
        .child(DecoratedBox::new(
            BoxDecoration::new()
                .color(dot_color)
                .shape(BoxShape::Circle),
        ))
        .into_widget();

    let info = Expanded::new(
        Column::new()
            .cross_axis_alignment(CrossAxisAlignment::Start)
            .main_axis_size(MainAxisSize::Min)
            .spacing(2.0)
            .children([
                Text::new(row.name.clone())
                    .style(
                        TextStyle::new()
                            .font_size(14.0)
                            .font_weight(FontWeight::W600)
                            .color(TEXT_PRIMARY),
                    )
                    .overflow(TextOverflow::Ellipsis)
                    .max_lines(1)
                    .into_widget(),
                Text::new(row.source_label.clone())
                    .style(TextStyle::new().font_size(11.0).color(TEXT_MUTED))
                    .overflow(TextOverflow::Ellipsis)
                    .max_lines(1)
                    .into_widget(),
            ])
            .into_widget(),
    )
    .into_widget();

    let actions = app_row_actions(row, on_launch_or_focus, on_stop, on_remove);

    DecoratedBox::new(
        BoxDecoration::new()
            .color(CARD_COLOR)
            .border_radius(BorderRadius::circular(10.0))
            .border(Border::all(
                BORDER_COLOR,
                1.0,
                BorderStyle::Solid,
                BorderSide::STROKE_ALIGN_INSIDE,
            )),
    )
    .child(
        Padding::new(EdgeInsetsGeometry::symmetric(12.0, 14.0)).child(
            Row::new()
                .cross_axis_alignment(CrossAxisAlignment::Center)
                .spacing(12.0)
                .children([dot, info, actions]),
        ),
    )
    .into_widget()
}

fn app_row_actions(
    row: &AppRowModel,
    on_launch_or_focus: &ValueChanged<String>,
    on_stop: &ValueChanged<String>,
    on_remove: &ValueChanged<String>,
) -> WidgetRef {
    let mut buttons = Vec::new();

    match row.state {
        AppRowState::Launching => {
            buttons.push(
                CupertinoButton::tinted(
                    Text::new("Starting...")
                        .style(TextStyle::new().font_size(12.0))
                        .into_widget(),
                    None,
                )
                .size_style(CupertinoButtonSize::Small)
                .into_widget(),
            );
        }
        AppRowState::Running => {
            let focus_cb = on_launch_or_focus.clone();
            let focus_id = row.id.clone();
            buttons.push(
                CupertinoButton::tinted(
                    Text::new("Focus")
                        .style(TextStyle::new().font_size(12.0))
                        .into_widget(),
                    Some(Listener::new(move |app| focus_cb(app, focus_id.clone()))),
                )
                .size_style(CupertinoButtonSize::Small)
                .into_widget(),
            );

            let stop_cb = on_stop.clone();
            let stop_id = row.id.clone();
            buttons.push(
                CupertinoButton::new(
                    Text::new("Stop")
                        .style(TextStyle::new().font_size(12.0).color(ACCENT_DANGER))
                        .into_widget(),
                    Some(Listener::new(move |app| stop_cb(app, stop_id.clone()))),
                )
                .size_style(CupertinoButtonSize::Small)
                .into_widget(),
            );
        }
        AppRowState::Stopped => {
            let launch_cb = on_launch_or_focus.clone();
            let launch_id = row.id.clone();
            buttons.push(
                CupertinoButton::filled(
                    Text::new("Launch")
                        .style(TextStyle::new().font_size(12.0))
                        .into_widget(),
                    Some(Listener::new(move |app| launch_cb(app, launch_id.clone()))),
                )
                .size_style(CupertinoButtonSize::Small)
                .into_widget(),
            );

            let remove_cb = on_remove.clone();
            let remove_id = row.id.clone();
            buttons.push(
                CupertinoButton::new(
                    Text::new("Remove")
                        .style(TextStyle::new().font_size(12.0).color(TEXT_MUTED))
                        .into_widget(),
                    Some(Listener::new(move |app| remove_cb(app, remove_id.clone()))),
                )
                .size_style(CupertinoButtonSize::Small)
                .into_widget(),
            );
        }
    }

    Row::new()
        .main_axis_size(MainAxisSize::Min)
        .spacing(6.0)
        .children(buttons)
        .into_widget()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use waft::testing::{WidgetTester, find};
    use waft::ui::TargetPlatform;
    use waft::{Brightness, Directionality, TextDirection};
    use waft_cupertino::{CupertinoTheme, CupertinoThemeData};
    use waft_test::{TestPlatform, TestView};

    use super::*;

    struct Calls<T>(Rc<RefCell<Vec<T>>>);

    impl<T: Clone + 'static> Calls<T> {
        fn new() -> Self {
            Self(Rc::new(RefCell::new(Vec::new())))
        }

        fn value_cb(&self) -> ValueChanged<T> {
            let calls = Rc::clone(&self.0);
            Rc::new(move |_app, value| calls.borrow_mut().push(value))
        }

        fn recorded(&self) -> Vec<T> {
            self.0.borrow().clone()
        }
    }

    impl Calls<()> {
        fn listener(&self) -> Listener {
            let calls = Rc::clone(&self.0);
            Listener::new(move |_app| calls.borrow_mut().push(()))
        }
    }

    fn tester_with(page: LauncherPage) -> WidgetTester {
        let view = TestView::new(640.0, 480.0);
        let mut tester =
            WidgetTester::with_view(TestPlatform::new().on(TargetPlatform::MacOS), view);
        tester.pump_widget(
            Directionality::new(
                TextDirection::Ltr,
                CupertinoTheme::new(
                    CupertinoThemeData::new().with_brightness(Brightness::Dark),
                    page.into_widget(),
                )
                .into_widget(),
            )
            .into_widget(),
        );
        tester.pump();
        tester
    }

    #[test]
    fn empty_state_renders_and_add_button_fires_callback() {
        let added = Calls::<()>::new();
        let dismissed = Calls::<()>::new();
        let mut tester = tester_with(LauncherPage {
            model: LauncherModel::default(),
            on_add_wasm: added.listener(),
            on_launch_or_focus: Calls::new().value_cb(),
            on_stop: Calls::new().value_cb(),
            on_remove: Calls::new().value_cb(),
            on_dismiss_error: dismissed.listener(),
        });

        assert!(
            !find::text("No apps registered yet")
                .evaluate(&tester)
                .is_empty()
        );
        assert!(
            !find::text("0 running · 0 apps")
                .evaluate(&tester)
                .is_empty()
        );

        tester.tap(find::text("Add .wasm..."));
        tester.pump();
        assert_eq!(added.recorded().len(), 1);
    }

    #[test]
    fn app_rows_route_launch_focus_stop_remove_and_dismiss_error() {
        let launches = Calls::<String>::new();
        let stops = Calls::<String>::new();
        let removes = Calls::<String>::new();
        let dismissed = Calls::<()>::new();

        let model = LauncherModel {
            rows: vec![
                AppRowModel {
                    id: "hummingbird".to_owned(),
                    name: "Hummingbird".to_owned(),
                    source_label: "/apps/hummingbird.wasm".to_owned(),
                    state: AppRowState::Running,
                },
                AppRowModel {
                    id: "gpui-hello".to_owned(),
                    name: "GPUI Hello".to_owned(),
                    source_label: "/apps/gpui-hello.wasm".to_owned(),
                    state: AppRowState::Stopped,
                },
                AppRowModel {
                    id: "zed".to_owned(),
                    name: "Zed".to_owned(),
                    source_label: "/apps/zed.wasm".to_owned(),
                    state: AppRowState::Launching,
                },
            ],
            running_count: 1,
            error: Some("failed to open file".to_owned()),
        };

        let mut tester = tester_with(LauncherPage {
            model,
            on_add_wasm: Calls::new().listener(),
            on_launch_or_focus: launches.value_cb(),
            on_stop: stops.value_cb(),
            on_remove: removes.value_cb(),
            on_dismiss_error: dismissed.listener(),
        });

        assert!(
            !find::text("1 running · 3 apps")
                .evaluate(&tester)
                .is_empty()
        );
        assert!(!find::text("Starting...").evaluate(&tester).is_empty());
        assert!(
            !find::text("failed to open file")
                .evaluate(&tester)
                .is_empty()
        );

        tester.tap(find::text("Focus"));
        tester.tap(find::text("Stop"));
        tester.tap(find::text("Launch"));
        tester.tap(find::text("Remove"));
        tester.tap(find::text("Dismiss"));
        tester.pump();

        assert_eq!(
            launches.recorded(),
            vec!["hummingbird".to_owned(), "gpui-hello".to_owned()]
        );
        assert_eq!(stops.recorded(), vec!["hummingbird".to_owned()]);
        assert_eq!(removes.recorded(), vec!["gpui-hello".to_owned()]);
        assert_eq!(dismissed.recorded().len(), 1);
    }
}
