//! What the tests of the deck read of a phone's shell (`state::test_shell`): the tabs, how far
//! each got, and the views of the apps in them; and, for the tests of what the deck shows, a phone
//! that draws ([`TestPhone`]).
//!
//! A test of the deck's state plays the host drawing nothing, on a [`TestShell`] of a phone. An
//! end-to-end test of what shows draws the frames asked for, sixty a second on the test's clock,
//! and reads what a user would see: the widgets and labels on screen, and the bars. The deck's
//! gestures and drawing have unit tests beside them (`ui::deck`, `logic::deck_geometry`,
//! `logic::tab_list`), and do not belong here, where each test starts the whole of WaOS.

use waft::ui::{
    Contact, EmbedderClient, PointerDeviceKind, PointerReport, ReportedChange, TargetPlatform,
    View, ViewId,
};
use waft::{AnyElement, App, Offset, Opacity, Text, WidgetsBinding, downcast_widget};
use waft_test::BarsShown;
use waos_engine::{ExitStatus, ProgramView};
use waos_package::ProgramId;
use waos_program_window::{WindowRestoration, WindowRole};

use super::tabs::{TabContent, TabStage, Tabs};
use crate::state::test_shell::{
    Environment, FRAME_INTERVAL, PHONE_PIXEL_RATIO, PhoneScreen, TestShell,
};

pub(crate) const TRIANGLE: &str = "dev.example.triangle";
pub(crate) const SURVEY: &str = "dev.example.survey";
pub(crate) const TRAP: &str = "dev.example.trap";
pub(crate) const TWO_WINDOWS: &str = "dev.example.twowindows";
pub(crate) const BACK: &str = "dev.example.back";

/// How many frames in a row must ask for no other before the deck counts as settled, and how many
/// a settling may take at most.
const QUIET_FRAMES: usize = 6;
const MOST_SETTLING_FRAMES: usize = 900;

/// An iPhone with `installed`, its apps in the deck's tabs, each a test app's component under an
/// id and a name.
pub(crate) fn iphone(installed: &[(&'static str, &'static str, &'static str)]) -> TestShell {
    TestShell::start(Environment::phone(TargetPlatform::IOS, installed))
}

/// An iPad with `installed`, its apps in window scenes of their own, until the user shows apps inside
/// WaOS.
pub(crate) fn ipad(installed: &[(&'static str, &'static str, &'static str)]) -> TestShell {
    TestShell::start(Environment::ipad(installed))
}

/// An Android phone with `installed`, its apps in windows of their own, as Android's tasks are,
/// until the user chooses tabs.
pub(crate) fn android(installed: &[(&'static str, &'static str, &'static str)]) -> TestShell {
    TestShell::start(Environment::phone(TargetPlatform::Android, installed))
}

/// Opens the app `id` through the library, as a tap on its icon does, and waits for nothing.
pub(crate) fn start_opening(phone: &mut TestShell, id: &str) {
    let id: ProgramId = id.parse().unwrap();
    phone.update_library(|library, cx| library.open(&id, cx));
}

/// Opens `id` from the library and waits for its first window to arrive, on a phone that makes a
/// window for each request.
pub(crate) fn open_in_a_window(phone: &mut TestShell, id: &str) {
    start_opening(phone, id);
    phone.run_until("its window arrives", |phone| {
        phone.runs(id) && !app_views(phone, id).is_empty()
    });
}

/// What the first window of `id` carries, by which the system restores it.
pub(crate) fn first_window_of(id: &str) -> String {
    WindowRestoration {
        program: id.to_owned(),
        role: WindowRole::First,
    }
    .initial_data()
}

/// Opens the app `id` through the library, and waits until it runs in its tab.
pub(crate) fn open(phone: &mut TestShell, id: &str) {
    start_opening(phone, id);
    phone.run_until("the app runs in its tab", |phone| {
        stage(phone, id) == Some("running")
    });
}

/// Closes the tab at `index`, as its card's close in the overview does.
pub(crate) fn close_tab(phone: &mut TestShell, index: usize) {
    let tabs = phone.tabs();
    phone.update(&tabs, |tabs, cx| {
        let tab = tabs.list().tabs()[index].id;
        tabs.close(tab, cx);
    });
}

/// Closes the tab of `id`, as the library's Close on its icon does.
pub(crate) fn close(phone: &mut TestShell, id: &str) {
    let id: ProgramId = id.parse().unwrap();
    let tabs = phone.tabs();
    phone.update(&tabs, |tabs, cx| tabs.close_program(&id, cx));
}

/// What `read` answers of the stage of `id`'s tab; none without a tab.
fn read_stage<R>(phone: &TestShell, id: &str, read: impl FnOnce(&TabStage) -> R) -> Option<R> {
    phone.read(&phone.tabs(), |tabs: &Tabs| {
        tabs.tabs()
            .find_map(|tab| match tab.content {
                TabContent::Program { id: app, stage } if app.as_str() == id => Some(stage),
                _ => None,
            })
            .map(read)
    })
}

/// How far the tab of `id` got: starting, waiting, running, ended or not opened; none without a
/// tab.
pub(crate) fn stage(phone: &TestShell, id: &str) -> Option<&'static str> {
    read_stage(phone, id, |stage| match stage {
        TabStage::Starting => "starting",
        TabStage::Waiting => "waiting",
        TabStage::NotOpened(_) => "not opened",
        TabStage::Running(_) => "running",
        TabStage::Ended { .. } => "ended",
    })
}

/// How the app of `id`'s tab ended; none while it runs, or without a tab.
pub(crate) fn end(phone: &TestShell, id: &str) -> Option<ExitStatus> {
    read_stage(phone, id, |stage| match stage {
        TabStage::Ended { end, .. } => Some(end.clone()),
        _ => None,
    })
    .flatten()
}

/// What each tab is, in order: the home, or its app's id.
pub(crate) fn tab_kinds(phone: &TestShell) -> Vec<String> {
    phone.read(&phone.tabs(), |tabs: &Tabs| {
        tabs.tabs()
            .map(|tab| match tab.content {
                TabContent::Home => "home".to_owned(),
                TabContent::Program { id, .. } => id.to_string(),
                TabContent::Prompt { id } => format!("the prompt of {id}"),
            })
            .collect()
    })
}

/// What the current tab is: the home, or its app's id.
pub(crate) fn current_tab(phone: &TestShell) -> String {
    let index = phone.read(&phone.tabs(), |tabs: &Tabs| {
        let current = tabs.list().current();
        tabs.list().index_of(current).expect("it is open")
    });
    tab_kinds(phone).swap_remove(index)
}

/// Every view of the app `id` running, in the order they arrived.
pub(crate) fn app_views(phone: &TestShell, id: &str) -> Vec<ProgramView> {
    phone.instance(id).expect("it runs").views()
}

/// The app `id` running, and its one view.
pub(crate) fn app_view(phone: &TestShell, id: &str) -> ProgramView {
    let views = app_views(phone, id);
    assert_eq!(views.len(), 1, "the tab's view, and no other");
    views.into_iter().next().unwrap()
}

/// A phone's shell that draws, for a test of what the deck shows: the frames asked for, sixty a
/// second on the test's clock, and the user's taps and Back.
pub(crate) struct TestPhone {
    pub(crate) shell: TestShell,
}

impl TestPhone {
    /// An iPhone of tabs with `installed`, its first frames drawn.
    pub(crate) fn iphone(installed: &[(&'static str, &'static str, &'static str)]) -> TestPhone {
        TestPhone::over(iphone(installed))
    }

    /// An Android phone of tasks with `installed`, its first frames drawn.
    pub(crate) fn android(installed: &[(&'static str, &'static str, &'static str)]) -> TestPhone {
        TestPhone::over(android(installed))
    }

    fn over(shell: TestShell) -> TestPhone {
        let mut phone = TestPhone { shell };
        phone.settle();
        phone
    }

    /// Opens the app `id` through the library, and waits until it runs in its tab and the deck
    /// has settled on it.
    pub(crate) fn open(&mut self, id: &str) {
        start_opening(&mut self.shell, id);
        self.settle_until("the app runs in its tab", |phone| {
            stage(phone, id) == Some("running")
        });
    }

    /// Sends the deck to the page of `id`'s tab, or to the home's, and lets it settle.
    pub(crate) fn show(&mut self, id: Option<&str>) {
        let id: Option<ProgramId> = id.map(|id| id.parse().unwrap());
        let tabs = self.shell.tabs();
        self.shell.update(&tabs, |tabs, cx| {
            match id.and_then(|id| tabs.list().tab_of(&id)) {
                Some(tab) => tabs.show_page(tab, cx),
                None => {
                    tabs.go_home(cx);
                }
            }
        });
        self.settle();
    }

    /// Closes the tab of `id`, as the library's Close on its icon does, and lets the deck settle.
    pub(crate) fn close(&mut self, id: &str) {
        close(&mut self.shell, id);
        self.settle();
    }

    /// Each time the system's bars over the phone's screen were hidden or shown again, oldest
    /// first.
    pub(crate) fn bars_shown(&self) -> Vec<BarsShown> {
        self.screen().view.test_host().bars_shown()
    }

    fn screen(&self) -> &PhoneScreen {
        (self.shell.platform.phone_screen.as_deref()).expect("a phone's screen")
    }

    /// Whether a widget of type `W` is on screen.
    pub(crate) fn has<W: 'static>(&self) -> bool {
        let mut app = self.shell.shell.app();
        elements_in_sight(&mut app)
            .into_iter()
            .any(|element| downcast_widget::<W>(element.widget(&app).as_ref()).is_some())
    }

    /// Every label shown.
    pub(crate) fn labels(&self) -> Vec<String> {
        let mut app = self.shell.shell.app();
        elements_in_sight(&mut app)
            .into_iter()
            .filter_map(|element| label_of(&app, element))
            .collect()
    }

    pub(crate) fn shows(&self, text: &str) -> bool {
        self.labels().iter().any(|label| label == text)
    }

    /// The user's Back in `view`: answers whether the app handled it.
    pub(crate) fn back_in(&mut self, view: ViewId) -> bool {
        let handled = self.shell.back_in(view);
        self.pump();
        handled
    }

    /// A finger taps `view` at `at`, in its points.
    pub(crate) fn tap_in(&mut self, view: ViewId, at: Offset) {
        for change in [
            ReportedChange::Add,
            ReportedChange::Down { buttons: 1 },
            ReportedChange::Up { buttons: 0 },
            ReportedChange::Remove,
        ] {
            self.shell.shell.pointer_reports(vec![PointerReport {
                view_id: view,
                time_stamp: self.shell.elapsed,
                device: 1,
                kind: PointerDeviceKind::Touch,
                position: [at.dx() * PHONE_PIXEL_RATIO, at.dy() * PHONE_PIXEL_RATIO],
                change,
                contact: Contact::default(),
            }]);
        }
        self.pump();
    }

    /// A finger taps the label `text` at its middle, on the phone's screen.
    #[track_caller]
    pub(crate) fn tap(&mut self, text: &str) {
        let at = self.middle_of(text);
        let screen = self.screen().view.id();
        self.tap_in(screen, at);
    }

    /// Where the middle of the label `text` is on the phone's screen, in its points.
    #[track_caller]
    fn middle_of(&self, text: &str) -> Offset {
        let mut app = self.shell.shell.app();
        let label = elements_in_sight(&mut app)
            .into_iter()
            .find(|element| label_of(&app, *element).as_deref() == Some(text))
            .unwrap_or_else(|| panic!("{text:?} is shown"));
        let label = (label.find_render_object(&app))
            .and_then(|label| label.as_box())
            .expect("a label is laid out in a box");
        label.local_to_global(&app, label.size(&app).center(Offset::ZERO), None)
    }

    /// Frames until the deck asks for no more: what the last step started has settled.
    pub(crate) fn settle(&mut self) {
        let mut quiet = 0;
        for _ in 0..MOST_SETTLING_FRAMES {
            quiet = if self.pump() { 0 } else { quiet + 1 };
            if quiet >= QUIET_FRAMES {
                return;
            }
        }
    }

    /// Plays the host, drawing, until `done`, and then until the deck has settled.
    #[track_caller]
    pub(crate) fn settle_until(&mut self, what: &str, done: impl Fn(&TestShell) -> bool) {
        self.shell.run_drawing_until(what, done);
        self.settle();
    }

    /// One turn of the host's loop: the app's tasks run, and the frame asked for is drawn a
    /// frame's time later. Whether a frame was asked for.
    pub(crate) fn pump(&mut self) -> bool {
        self.shell.turn();
        self.shell.elapsed += FRAME_INTERVAL;
        self.shell.draw()
    }
}

/// Every element mounted that a user could see: onstage, as a finder skipping offstage widgets
/// walks them, and none drawn at no opacity.
fn elements_in_sight(app: &mut App) -> Vec<AnyElement> {
    let Some(root) = WidgetsBinding::instance(app).root_element(app) else {
        return Vec::new();
    };
    let mut elements = vec![root];
    let mut index = 0;
    while index < elements.len() {
        let element = elements[index];
        let widget = element.widget(app);
        let hidden =
            downcast_widget::<Opacity>(widget.as_ref()).is_some_and(|widget| widget.opacity == 0.0);
        if !hidden {
            element.debug_visit_onstage_children(app, &mut |child| elements.push(child));
        }
        index += 1;
    }
    elements
}

/// The phone, with triangle installed and opened in its tab, running.
pub(crate) fn with_triangle_running() -> TestPhone {
    let mut phone = TestPhone::iphone(&[(waos_test_programs::TRIANGLE, TRIANGLE, "Triangle")]);
    phone.open(TRIANGLE);
    phone
}

/// The text `element` shows, when it is a `Text` of plain text.
fn label_of(app: &App, element: AnyElement) -> Option<String> {
    downcast_widget::<Text>(element.widget(app).as_ref())?
        .data
        .clone()
}
