//! Scrollable sliver container pairing `CupertinoScrollbar` and `CustomScrollView` with a
//! dedicated `ScrollController`.
//!
//! Sharing an explicit controller avoids `PrimaryScrollController` lookup panics on desktop
//! platforms (where `ScrollView::primary` defaults to `false` and hovering a scrollbar without a
//! controller panics with "The Scrollbar's ScrollController has no ScrollPosition attached") and
//! prevents controller collisions when multiple scroll views exist in the same tree (e.g. a modal
//! sheet above the launcher).

use std::fmt;

use waft::{
    App, BuildContext, CustomScrollView, Handle, IntoWidget, Ref, ScrollController,
    ScrollControllerLeaf, ScrollControllerRef, State, StateData, StatefulWidget, WidgetRef,
};
use waft_cupertino::CupertinoScrollbar;

/// `CustomScrollView` wrapped in `CupertinoScrollbar` with a dedicated, managed `ScrollController`.
pub struct WaosScrollView {
    slivers: Vec<WidgetRef>,
}

impl WaosScrollView {
    pub fn new(slivers: impl IntoIterator<Item = WidgetRef>) -> Self {
        Self {
            slivers: slivers.into_iter().collect(),
        }
    }
}

impl fmt::Debug for WaosScrollView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaosScrollView")
            .field("slivers", &self.slivers.len())
            .finish()
    }
}

impl StatefulWidget for WaosScrollView {
    type State = WaosScrollViewState;

    fn create_state(&self) -> WaosScrollViewState {
        WaosScrollViewState {
            state: StateData::new(),
            controller: None,
        }
    }
}

pub struct WaosScrollViewState {
    state: StateData<WaosScrollView>,
    controller: Option<Ref<ScrollController>>,
}

impl State for WaosScrollViewState {
    type Widget = WaosScrollView;
    waft::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let controller = ScrollController::new(app, 0.0, true, None, None, None);
        app.get_mut(self).controller = Some(controller);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(controller) = app.get_mut(self).controller.take() {
            controller.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, _context: BuildContext) -> WidgetRef {
        let controller: ScrollControllerRef = app
            .get(self)
            .controller
            .as_ref()
            .expect("initialized in init_state")
            .erase();
        let slivers = self.widget(app).slivers.clone();
        CupertinoScrollbar::new(
            CustomScrollView::new()
                .controller(controller.clone())
                .slivers(slivers),
        )
        .controller(controller)
        .into_widget()
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use waft::testing::{TestPointer, WidgetTester};
    use waft::ui::TargetPlatform;
    use waft::{Offset, SizedBox, SliverChildListDelegate, SliverList, Text};
    use waft_cupertino::CupertinoApp;
    use waft_test::{TestPlatform, TestView};

    use super::*;

    #[test]
    fn desktop_mouse_hover_over_waos_scroll_view_does_not_panic() {
        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::MacOS),
            TestView::new(500.0, 400.0),
        );
        let items: Vec<WidgetRef> = (0..20)
            .map(|i| {
                SizedBox::new()
                    .height(48.0)
                    .child(Text::new(format!("Item {i}")))
                    .into_widget()
            })
            .collect();
        tester.pump_widget(
            CupertinoApp::new()
                .debug_show_checked_mode_banner(false)
                .home(WaosScrollView::new([SliverList::new(Rc::new(
                    SliverChildListDelegate::new(items),
                ))
                .into_widget()]))
                .into_widget(),
        );
        tester.pump();

        // Hover across the scroll area and scrollbar edge on desktop (previously panicked).
        let mut mouse = TestPointer::mouse(1, 0);
        tester.add_pointer(&mut mouse, Offset::new(250.0, 200.0));
        tester.pump();
        tester.move_to(&mut mouse, Offset::new(494.0, 120.0), false);
        tester.pump();
    }
}
