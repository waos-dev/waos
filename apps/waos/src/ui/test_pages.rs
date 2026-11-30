//! What a test of a page over values stands on, as Flutter's widget tests stand on
//! `flutter_test`: a tester on the system the page's controls are for, the page under its
//! controls' app, and the calls its callbacks get. Nothing of WaOS is started.

use std::cell::RefCell;
use std::rc::Rc;

use waft::ui::TargetPlatform;
use waft::{IntoWidget, Listener, Size, ValueChanged, WidgetRef};
use waft_cupertino::CupertinoApp;
use waft_test::{TestPlatform, TestView};
use waft_widgets::testing::WidgetTester;

use crate::ui::library::fluent::fluent_app;

/// The launcher's card, which the library's pages fill on a desktop.
const DESKTOP_WINDOW: Size = Size::new(680.0, 460.0);

/// A phone's screen, in points.
const PHONE_SCREEN: Size = Size::new(390.0, 844.0);

/// A tablet's screen, an iPad Air's held upright, in points: wide enough for Fluent's layout.
const TABLET_SCREEN: Size = Size::new(820.0, 1180.0);

/// A tester on macOS, its view the launcher's card, for a page in Fluent's controls.
pub(crate) fn desktop_tester() -> WidgetTester {
    tester_on(TargetPlatform::MacOS, DESKTOP_WINDOW)
}

/// A tester on iOS, its view a phone's screen, for a page in Cupertino's widgets.
pub(crate) fn phone_tester() -> WidgetTester {
    tester_on(TargetPlatform::IOS, PHONE_SCREEN)
}

/// A tester on iPadOS, its view a tablet's screen, for a page in Fluent's controls on a touch
/// screen.
pub(crate) fn tablet_tester() -> WidgetTester {
    tester_on(TargetPlatform::IOS, TABLET_SCREEN)
}

fn tester_on(system: TargetPlatform, size: Size) -> WidgetTester {
    let view = TestView::new(size.width(), size.height());
    WidgetTester::with_view(TestPlatform::new().on(system), view)
}

/// `page` under the app the library's pages are shown in, in Fluent's controls.
pub(crate) fn in_fluent<K>(page: impl IntoWidget<K>) -> WidgetRef {
    fluent_app(page.into_widget())
}

/// `page` under Cupertino's app, as the library's pages are on a phone.
pub(crate) fn in_cupertino<K>(page: impl IntoWidget<K>) -> WidgetRef {
    CupertinoApp::new().home(page).into_widget()
}

/// What a callback was called with, in the order of the calls.
pub(crate) struct Calls<T>(Rc<RefCell<Vec<T>>>);

impl<T: Clone + 'static> Calls<T> {
    pub(crate) fn new() -> Calls<T> {
        Calls(Rc::new(RefCell::new(Vec::new())))
    }

    /// A callback that keeps what it is called with.
    pub(crate) fn callback(&self) -> ValueChanged<T> {
        let calls = Rc::clone(&self.0);
        Rc::new(move |_app, value| calls.borrow_mut().push(value))
    }

    /// What the callbacks were called with so far.
    pub(crate) fn made(&self) -> Vec<T> {
        self.0.borrow().clone()
    }
}

impl Calls<()> {
    /// A listener that keeps each call.
    pub(crate) fn listener(&self) -> Listener {
        let calls = Rc::clone(&self.0);
        Listener::new(move |_app| calls.borrow_mut().push(()))
    }
}

/// A callback for what a test does not look at.
pub(crate) fn ignored<T: 'static>() -> ValueChanged<T> {
    Rc::new(|_app, _value| {})
}
