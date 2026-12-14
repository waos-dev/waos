//! Non-intrusive host overlay rendered above a guest view while physical input is ignored
//! (`--ignore-input` / `ext.waos.emulate`).
//!
//! Because `ext.waos.screenshot` reads the guest's raw `CompositionLayer`, this host overlay gives
//! the human an unmistakable visual indicator and one-click `Unlock` escape hatch without ever
//! polluting captured guest screenshots.

use std::fmt;

use waft::{
    Align, Alignment, AlignmentGeometry, App, Border, BorderRadius, BorderSide, BorderStyle,
    BoxDecoration, BuildContext, Color, CrossAxisAlignment, DecoratedBox, Directionality,
    EdgeInsets, EdgeInsetsGeometry, FontWeight, GestureDetector, HitTestBehavior, IgnorePointer,
    IntoWidget, Listener, MainAxisSize, MouseRegion, Padding, Row, SizedBox, Stack, StackFit,
    StatelessWidget, Text, TextDirection, TextStyle, WidgetRef,
};
use waft_services::SystemMouseCursors;

const ACCENT_BORDER: Color = Color::from_argb(0xD9, 0x0A, 0x84, 0xFF);
const PILL_BG: Color = Color::from_argb(0xD9, 0x1C, 0x1C, 0x1E);
const PILL_BORDER: Color = Color::from_argb(0x40, 0xFF, 0xFF, 0xFF);
const LABEL_COLOR: Color = Color::from_argb(0xF0, 0xF5, 0xF5, 0xF7);
const UNLOCK_BG: Color = Color::from_argb(0xFF, 0x0A, 0x84, 0xFF);
const UNLOCK_TEXT: Color = Color::from_argb(0xFF, 0xFF, 0xFF, 0xFF);

/// Wraps a guest canvas with a subtle lock border and a top-center `Input Locked · Unlock` pill.
pub struct InputLockOverlay {
    pub child: WidgetRef,
    pub on_unlock: Listener,
}

impl fmt::Debug for InputLockOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InputLockOverlay").finish_non_exhaustive()
    }
}

impl StatelessWidget for InputLockOverlay {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let border = IgnorePointer::new()
            .child(
                DecoratedBox::new(BoxDecoration::new().border(Border::all(
                    ACCENT_BORDER,
                    2.0,
                    BorderStyle::Solid,
                    BorderSide::STROKE_ALIGN_INSIDE,
                )))
                .into_widget(),
            )
            .into_widget();

        let unlock_button = MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .child(
                GestureDetector::new()
                    .behavior(HitTestBehavior::Opaque)
                    .on_tap(self.on_unlock.clone())
                    .child(
                        DecoratedBox::new(
                            BoxDecoration::new()
                                .color(UNLOCK_BG)
                                .border_radius(BorderRadius::circular(10.0)),
                        )
                        .child(
                            Padding::new(EdgeInsetsGeometry::from(EdgeInsets::symmetric(
                                4.0, 10.0,
                            )))
                            .child(
                                Text::new("Unlock")
                                    .style(
                                        TextStyle::new()
                                            .color(UNLOCK_TEXT)
                                            .font_size(12.0)
                                            .font_weight(FontWeight::W600),
                                    )
                                    .into_widget(),
                            )
                            .into_widget(),
                        )
                        .into_widget(),
                    )
                    .into_widget(),
            )
            .into_widget();

        let pill = Align::new()
            .alignment(AlignmentGeometry::Alignment(Alignment::TOP_CENTER))
            .child(
                Padding::new(EdgeInsetsGeometry::from(EdgeInsets::only(
                    0.0, 10.0, 0.0, 0.0,
                )))
                .child(
                    DecoratedBox::new(
                        BoxDecoration::new()
                            .color(PILL_BG)
                            .border(Border::all(
                                PILL_BORDER,
                                1.0,
                                BorderStyle::Solid,
                                BorderSide::STROKE_ALIGN_INSIDE,
                            ))
                            .border_radius(BorderRadius::circular(14.0)),
                    )
                    .child(
                        Padding::new(EdgeInsetsGeometry::from(EdgeInsets::only(
                            12.0, 4.0, 5.0, 4.0,
                        )))
                        .child(
                            Row::new()
                                .main_axis_size(MainAxisSize::Min)
                                .cross_axis_alignment(CrossAxisAlignment::Center)
                                .children(vec![
                                    Text::new("Input Locked")
                                        .style(
                                            TextStyle::new()
                                                .color(LABEL_COLOR)
                                                .font_size(12.0)
                                                .font_weight(FontWeight::W500),
                                        )
                                        .into_widget(),
                                    SizedBox::new().width(8.0).into_widget(),
                                    unlock_button,
                                ])
                                .into_widget(),
                        )
                        .into_widget(),
                    )
                    .into_widget(),
                )
                .into_widget(),
            )
            .into_widget();

        Directionality::new(
            TextDirection::Ltr,
            Stack::new()
                .fit(StackFit::Expand)
                .children(vec![self.child.clone(), border, pill])
                .into_widget(),
        )
        .into_widget()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use waft::TargetPlatform;
    use waft::testing::{WidgetTester, find};
    use waft_test::{TestPlatform, TestView};

    use super::*;

    #[test]
    fn tapping_unlock_pill_triggers_callback() {
        let unlocked = Arc::new(AtomicBool::new(false));
        let flag = unlocked.clone();

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::MacOS),
            TestView::new(400.0, 300.0),
        );
        tester.pump_widget(InputLockOverlay {
            child: SizedBox::new().into_widget(),
            on_unlock: Listener::new(move |_| {
                flag.store(true, Ordering::SeqCst);
            }),
        });
        tester.pump();

        tester.tap(find::text("Unlock"));
        tester.pump();

        assert!(unlocked.load(Ordering::SeqCst));
    }
}
