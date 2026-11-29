//! A desktop of the tests' own that draws, for the tests of what the library shows: a desktop's
//! shell (`state::test_shell`) with the library where the test's environment puts it, which
//! draws the frames asked for, a twentieth of a second apart, and taps and types as a user does.
//! What a test reads is what a user would see: the labels on screen, and the widgets beside them.
//! A test of the shell's state draws nothing, on a `TestShell` alone.

use std::rc::Rc;
use std::time::Duration;

use waft::ui::{
    Contact, EmbedderClient, KeyData, KeyEventDeviceType, KeyEventType, Offset, PointerDeviceKind,
    PointerReport, Rect, ReportedChange, TextAffinity, TextEditingValue, TextSelection, ViewId,
};
use waft::{
    AnyElement, App, Curves, ScrollPositionAlignmentPolicy, Scrollable, State as _, Text,
    WidgetsBinding, downcast_widget,
};
use waft_rendering::RenderEditable;
use waft_services::{LogicalKeyboardKey, PhysicalKeyboardKey};
use waft_test::{MockFileDialogs, TestWindow};
use waos::testing::packages::write_package_showing;
use waos_package::{Category, Manifest};

use super::Library;
use crate::state::test_shell::{Environment, Store, TestShell};
use crate::state::test_turns::{Turn, turn_until};

/// How far apart the frames are drawn.
const FRAME_INTERVAL: Duration = Duration::from_millis(50);

/// How many frames settle what a step started: a second's worth.
const SETTLING_FRAMES: usize = 20;

/// How many times [`LibraryDesktop::scroll_until_visible`] scrolls before it gives up: Flutter's
/// `scrollUntilVisible`'s default `maxScrolls`.
const MOST_SCROLLS: usize = 50;

pub(crate) struct LibraryDesktop {
    pub(crate) shell: TestShell,
    /// Whether the mouse was added, as a host adds it before its first event.
    mouse_added: bool,
}

impl LibraryDesktop {
    /// The desktop `environment` says, keeping what WaOS installs on files, as the app does, so
    /// an app installed from a package runs; its first frames drawn.
    pub(crate) fn start(environment: Environment) -> LibraryDesktop {
        let environment = Environment {
            store: Store::OnFiles,
            ..environment
        };
        let mut desktop = LibraryDesktop {
            shell: TestShell::start(environment),
            mouse_added: false,
        };
        desktop.settle();
        desktop
    }

    /// A package of `id` at `version`, named `name`, made of `component`, signed with the test's
    /// key and written to the test's folder.
    pub(crate) fn package(
        &self,
        id: &str,
        name: &str,
        version: &str,
        component: &[u8],
    ) -> std::path::PathBuf {
        self.shell.package(id, name, version, component)
    }

    /// A package of `id` named `name` at 1.0.0, filed under `category`, whose icon is the PNG
    /// `icon`, for a picture of the library with apps as their authors make them.
    pub(crate) fn package_showing(
        &self,
        id: &str,
        name: &str,
        category: Option<Category>,
        icon: &[u8],
    ) -> std::path::PathBuf {
        let packages = self.shell.folder.path().join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let manifest = Manifest::new(id.parse().unwrap(), name, "1.0.0".parse().unwrap())
            .unwrap()
            .with_category(category);
        write_package_showing(
            &packages,
            &manifest,
            waos::testing::installs::EMPTY_COMPONENT,
            icon,
            &self.shell.key,
        )
    }

    /// `act` on the library, then the frames it asks for.
    pub(crate) fn update(&mut self, act: impl FnOnce(&mut Library, &mut waft::Context<Library>)) {
        self.shell.update_library(act);
        self.settle();
    }

    pub(crate) fn read<R>(&self, read: impl FnOnce(&Library) -> R) -> R {
        read(self.shell.library.read(&self.shell.shell.app()))
    }

    /// Installs the test program at `component` as `id`, named `name`, at 1.0.0, from a package,
    /// its code compiled already (`waos::testing::installs`), and frames until the library shows it.
    pub(crate) fn install_compiled(&mut self, id: &str, name: &str, component: &str) {
        let bytes = std::fs::read(component).unwrap();
        let package = self.package(id, name, "1.0.0", &bytes);
        waos::testing::installs::install_package(&self.shell.waos, &package);
        let installed: waos_package::ProgramId = id.parse().unwrap();
        self.settle_until("the library shows the program", |desktop| {
            desktop.read(|library| library.installed_program(&installed).is_some())
        });
    }

    /// Frames until the package manager is done with every program, as after an install, its
    /// code compiled, and every removal the library asked for is done.
    pub(crate) fn settle_until_operations_end(&mut self) {
        self.settle_until("the package manager's work", |desktop| {
            desktop.read(Library::is_idle)
        });
    }

    /// The windows made so far, in the order they were asked for.
    pub(crate) fn windows(&self) -> Vec<Rc<TestWindow>> {
        self.shell.windows()
    }

    /// The system's file dialogs, which cancel each dialog until the test gives an answer.
    pub(crate) fn file_dialogs(&self) -> MockFileDialogs {
        self.shell.platform.file_dialogs.clone()
    }

    /// The window of `view` gained or lost the focus, as the host reports it.
    pub(crate) fn focus(&mut self, view: ViewId, focused: bool) {
        self.shell.focus(view, focused);
        self.settle();
    }

    /// Escape, pressed and released.
    pub(crate) fn press_escape(&mut self) {
        self.press(PhysicalKeyboardKey::ESCAPE, LogicalKeyboardKey::ESCAPE);
    }

    /// The key `physical`, meaning `logical`, pressed and released.
    pub(crate) fn press(&mut self, physical: PhysicalKeyboardKey, logical: LogicalKeyboardKey) {
        for event_type in [KeyEventType::Down, KeyEventType::Up] {
            self.shell.shell.key_data(KeyData {
                time_stamp: self.shell.elapsed,
                event_type,
                device_type: KeyEventDeviceType::Keyboard,
                physical: physical.usb_hid_usage,
                logical: logical.key_id,
                character: None,
                synthesized: false,
            });
        }
        self.settle();
    }

    /// The keyboard makes what is edited in the window of `view` read `text`, the caret after it,
    /// as typing it does.
    pub(crate) fn type_text(&mut self, view: ViewId, text: &str) {
        self.type_text_in_motion(view, text);
        self.settle();
    }

    /// Types as [`type_text`](Self::type_text) does, leaving what the typing starts in motion,
    /// for [`frames`](Self::frames) to show it move.
    pub(crate) fn type_text_in_motion(&mut self, view: ViewId, text: &str) {
        let typed = TextEditingValue::new()
            .text(text)
            .selection(TextSelection::collapsed(
                text.chars().count() as i32,
                TextAffinity::Downstream,
            ));
        self.shell.shell.text_input_editing_value(view, typed);
    }

    /// Taps the label `text` shows in the window of `view`, with the mouse.
    pub(crate) fn tap(&mut self, view: ViewId, text: &str) {
        let at = self.label_at(text);
        self.click_at(view, at, 1);
    }

    /// Taps the label `text` shows in the window of `view`, with the mouse, leaving what the tap
    /// starts in motion, for [`frames`](Self::frames) to show it move.
    pub(crate) fn tap_in_motion(&mut self, view: ViewId, text: &str) {
        let at = self.label_at(text);
        self.press_at(view, at, 1);
    }

    /// Draws `count` frames, each [`FRAME_INTERVAL`] after the last.
    pub(crate) fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.pump();
        }
    }

    /// Swipes a finger from `from` to `to` in the window of `view`, a frame's move at a time over
    /// half a second, then lifts it, as a swipe across a phone's screen.
    pub(crate) fn swipe(&mut self, view: ViewId, from: Offset, to: Offset) {
        const MOVES: usize = 10;
        let touch = |desktop: &mut LibraryDesktop, at: Offset, change| {
            desktop.shell.shell.pointer_reports(vec![PointerReport {
                view_id: view,
                time_stamp: desktop.shell.elapsed,
                device: 2,
                kind: PointerDeviceKind::Touch,
                position: [at.dx(), at.dy()],
                change,
                contact: Contact::default(),
            }]);
            desktop.pump();
        };
        touch(self, from, ReportedChange::Add);
        touch(self, from, ReportedChange::Down { buttons: 1 });
        for step in 1..=MOVES {
            let at = from + (to - from) * (step as f64 / MOVES as f64);
            touch(self, at, ReportedChange::Move { buttons: 1 });
        }
        touch(self, to, ReportedChange::Up { buttons: 0 });
        touch(self, to, ReportedChange::Remove);
        self.settle();
    }

    /// Clicks the label `text` shows in the window of `view` with the mouse's secondary button, as
    /// a right click does.
    pub(crate) fn right_click(&mut self, view: ViewId, text: &str) {
        let at = self.label_at(text);
        self.click_at(view, at, 2);
    }

    /// Taps the middle of the first widget of type `W` on screen that `which` picks, with the
    /// mouse: for a button with no label, as an icon's.
    pub(crate) fn tap_widget<W: 'static>(&mut self, view: ViewId, which: impl Fn(&W) -> bool) {
        let at = self
            .find_widget(&which)
            .unwrap_or_else(|| panic!("no such widget on screen: {:?}", self.labels()));
        self.click_at(view, at, 1);
    }

    /// Holds a finger on the label `text` shows in the window of `view` for a second, then lifts
    /// it, as a long press on a phone.
    pub(crate) fn long_press(&mut self, view: ViewId, text: &str) {
        let at = self.label_at(text);
        let touch = |desktop: &mut LibraryDesktop, change| {
            desktop.shell.shell.pointer_reports(vec![PointerReport {
                view_id: view,
                time_stamp: desktop.shell.elapsed,
                device: 2,
                kind: PointerDeviceKind::Touch,
                position: [at.dx(), at.dy()],
                change,
                contact: Contact::default(),
            }]);
            desktop.pump();
        };
        touch(self, ReportedChange::Add);
        touch(self, ReportedChange::Down { buttons: 1 });
        self.settle();
        touch(self, ReportedChange::Up { buttons: 0 });
        touch(self, ReportedChange::Remove);
        self.settle();
    }

    fn label_at(&self, text: &str) -> Offset {
        self.find(text)
            .unwrap_or_else(|| panic!("no label {text:?} on screen: {:?}", self.labels()))
    }

    /// Clicks at `at` in the window of `view` with the mouse's `buttons`, then lets what it
    /// started settle.
    fn click_at(&mut self, view: ViewId, at: Offset, buttons: i64) {
        self.press_at(view, at, buttons);
        self.settle();
    }

    /// Clicks at `at` in the window of `view` with the mouse's `buttons`.
    fn press_at(&mut self, view: ViewId, at: Offset, buttons: i64) {
        let mut changes = vec![
            ReportedChange::Hover { buttons: 0 },
            ReportedChange::Down { buttons },
            ReportedChange::Up { buttons: 0 },
        ];
        if !std::mem::replace(&mut self.mouse_added, true) {
            changes.insert(0, ReportedChange::Add);
        }
        for change in changes {
            self.shell.shell.pointer_reports(vec![PointerReport {
                view_id: view,
                time_stamp: self.shell.elapsed,
                device: 1,
                kind: PointerDeviceKind::Mouse,
                position: [at.dx(), at.dy()],
                change,
                contact: Contact::default(),
            }]);
            self.pump();
        }
    }

    /// Moves the mouse to `at`, in the window of `view`, with no button down.
    pub(crate) fn hover_at(&mut self, view: ViewId, at: Offset) {
        self.shell.shell.pointer_reports(vec![PointerReport {
            view_id: view,
            time_stamp: self.shell.elapsed,
            device: 1,
            kind: PointerDeviceKind::Mouse,
            position: [at.dx(), at.dy()],
            change: ReportedChange::Hover { buttons: 0 },
            contact: Contact::default(),
        }]);
        self.pump();
        self.settle();
    }

    /// Turns the mouse's wheel at `at`, in the window of `view`, by `delta` pixels, a positive
    /// one towards the content's end.
    fn wheel_at(&mut self, view: ViewId, at: Offset, delta: f64) {
        let mut changes = vec![
            ReportedChange::Hover { buttons: 0 },
            ReportedChange::Scroll {
                delta: [0.0, delta],
            },
        ];
        if !std::mem::replace(&mut self.mouse_added, true) {
            changes.insert(0, ReportedChange::Add);
        }
        for change in changes {
            self.shell.shell.pointer_reports(vec![PointerReport {
                view_id: view,
                time_stamp: self.shell.elapsed,
                device: 1,
                kind: PointerDeviceKind::Mouse,
                position: [at.dx(), at.dy()],
                change,
                contact: Contact::default(),
            }]);
            self.pump();
        }
    }

    /// Scrolls what holds the label `over` shows, in the window of `view`, by `delta` pixels at a
    /// time with the mouse's wheel where `over` was, a positive `delta` towards its end, until the
    /// label showing `text` is in what scrolls, at most [`MOST_SCROLLS`] times; then brings that
    /// label whole into view: Flutter's `WidgetController.scrollUntilVisible` (`flutter_test`'s
    /// `controller.dart`), a wheel where it drags, its finder's `skipOffstage` the label in the
    /// scrollable's viewport, and ending in `Scrollable.ensureVisible` as its `dragUntilVisible`
    /// does, but by the least scroll that shows the label whole, where Flutter's aligns it to the
    /// top, beneath a Cupertino page's bar.
    pub(crate) fn scroll_until_visible(
        &mut self,
        view: ViewId,
        text: &str,
        over: &str,
        delta: f64,
    ) {
        let at = self.label_at(over);
        let mut scrolls = MOST_SCROLLS;
        while scrolls > 0 && !self.in_its_viewport(text) {
            self.wheel_at(view, at, delta);
            scrolls -= 1;
        }
        let label = self
            .label_element(text)
            .filter(|_| self.in_its_viewport(text))
            .unwrap_or_else(|| panic!("no label {text:?} after scrolling: {:?}", self.labels()));
        let policy = if delta > 0.0 {
            ScrollPositionAlignmentPolicy::KeepVisibleAtEnd
        } else {
            ScrollPositionAlignmentPolicy::KeepVisibleAtStart
        };
        let brought = Scrollable::ensure_visible(
            &mut self.shell.shell.app(),
            label,
            0.0,
            Duration::ZERO,
            Curves::linear(),
            policy,
        );
        drop(brought);
        self.settle();
    }

    /// Whether the label showing `text` is built and overlaps the viewport of what scrolls it.
    fn in_its_viewport(&self, text: &str) -> bool {
        let Some(label) = self.label_element(text) else {
            return false;
        };
        let mut app = self.shell.shell.app();
        let Some(scrollable) = Scrollable::maybe_of(&mut app, label, None) else {
            return true;
        };
        let (Some(label), Some(viewport)) =
            (bounds(&app, label), bounds(&app, scrollable.context(&app)))
        else {
            return false;
        };
        label.bottom > viewport.top && label.top < viewport.bottom
    }

    /// Whether a widget of type `W` is on screen.
    pub(crate) fn has<W: 'static>(&self) -> bool {
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app)
            .into_iter()
            .any(|element| downcast_widget::<W>(element.widget(&app).as_ref()).is_some())
    }

    /// How many widgets of type `W` that `which` picks are on screen.
    pub(crate) fn count<W: 'static>(&self, which: impl Fn(&W) -> bool) -> usize {
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app)
            .into_iter()
            .filter(|element| {
                downcast_widget::<W>(element.widget(&app).as_ref()).is_some_and(&which)
            })
            .count()
    }

    /// Where the middle of the first widget of type `W` that `which` picks is, in its view.
    fn find_widget<W: 'static>(&self, which: &impl Fn(&W) -> bool) -> Option<Offset> {
        self.bounds_of(which).map(|bounds| bounds.center())
    }

    /// Where the first widget of type `W` that `which` picks is, in its view.
    pub(crate) fn bounds_of<W: 'static>(&self, which: &impl Fn(&W) -> bool) -> Option<Rect> {
        let mut app = self.shell.shell.app();
        let element = onstage_elements(&mut app).into_iter().find(|element| {
            downcast_widget::<W>(element.widget(&app).as_ref()).is_some_and(which)
        })?;
        bounds(&app, element)
    }

    /// The first widget of type `W` level with the label `text`, as a row's switch is with its
    /// name.
    pub(crate) fn widget_beside<W: Clone + 'static>(&self, text: &str) -> Option<W> {
        self.beside::<W>(text).map(|(widget, _)| widget)
    }

    /// Where the first widget of type `W` level with the label `text` is, in its view.
    pub(crate) fn bounds_beside<W: Clone + 'static>(&self, text: &str) -> Option<Rect> {
        self.beside::<W>(text).map(|(_, bounds)| bounds)
    }

    /// Taps the middle of the first widget of type `W` level with the label `text`, with the
    /// mouse.
    pub(crate) fn tap_beside<W: Clone + 'static>(&mut self, view: ViewId, text: &str) {
        let bounds = self
            .bounds_beside::<W>(text)
            .unwrap_or_else(|| panic!("nothing beside {text:?}: {:?}", self.labels()));
        self.click_at(view, bounds.center(), 1);
    }

    /// Scrolls what the label `over` is in to its end, with the mouse's wheel.
    pub(crate) fn scroll_to_end(&mut self, view: ViewId, over: &str) {
        let at = self.label_at(over);
        self.wheel_at(view, at, 100_000.0);
        self.settle();
    }

    /// Where the middle of each label showing `text` is, in its view.
    pub(crate) fn every(&self, text: &str) -> Vec<Offset> {
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app)
            .into_iter()
            .filter(|element| label_of(&app, *element).as_deref() == Some(text))
            .filter_map(|element| {
                let label = element.render_object(&app)?.as_box()?;
                let size = label.size(&app);
                let middle = Offset::new(size.width() / 2.0, size.height() / 2.0);
                Some(label.local_to_global(&app, middle, None))
            })
            .collect()
    }

    /// The first widget of type `W` whose height spans the middle of the label `text`, and where
    /// it is.
    fn beside<W: Clone + 'static>(&self, text: &str) -> Option<(W, Rect)> {
        let middle = self.find(text)?.dy();
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app).into_iter().find_map(|element| {
            let widget = downcast_widget::<W>(element.widget(&app).as_ref())?.clone();
            let bounds = bounds(&app, element)?;
            (bounds.top <= middle && middle <= bounds.bottom).then_some((widget, bounds))
        })
    }

    /// Whether the text field on screen draws its caret now: what its renderer is told, which
    /// follows the caret's blink.
    pub(crate) fn draws_a_caret(&self) -> bool {
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app).into_iter().any(|element| {
            element
                .render_object(&app)
                .and_then(|render| render.downcast::<RenderEditable>(&app))
                .is_some_and(|editable| *editable.show_cursor(&app).value(&app))
        })
    }

    /// Whether a label shows `text`.
    pub(crate) fn shows(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    /// Every label shown, for a failure to say what there is.
    pub(crate) fn labels(&self) -> Vec<String> {
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app)
            .into_iter()
            .filter_map(|element| label_of(&app, element))
            .collect()
    }

    /// The label showing `text`, built, on screen or in what a list builds around it.
    fn label_element(&self, text: &str) -> Option<AnyElement> {
        let mut app = self.shell.shell.app();
        onstage_elements(&mut app)
            .into_iter()
            .find(|element| label_of(&app, *element).as_deref() == Some(text))
    }

    /// Where the middle of the label showing `text` is, in its view.
    pub(crate) fn find(&self, text: &str) -> Option<Offset> {
        let element = self.label_element(text)?;
        let app = self.shell.shell.app();
        let label = element.render_object(&app)?.as_box()?;
        let size = label.size(&app);
        Some(label.local_to_global(
            &app,
            Offset::new(size.width() / 2.0, size.height() / 2.0),
            None,
        ))
    }

    /// Frames until what the last step started has settled.
    pub(crate) fn settle(&mut self) {
        for _ in 0..SETTLING_FRAMES {
            self.pump();
        }
    }

    /// Plays the host, drawing, until `done`, failing after `WITHIN`, and then until settled: a
    /// turn follows at once while the app has a frame, a window or a timer to turn for, and
    /// otherwise once a task wakes the app.
    #[track_caller]
    pub(crate) fn settle_until(&mut self, what: &str, done: impl Fn(&LibraryDesktop) -> bool) {
        let platform = Rc::clone(&self.shell.platform);
        turn_until(&platform.inner, what, || {
            self.pump();
            if done(self) {
                Turn::Done
            } else if self.shell.has_turns_to_draw() {
                Turn::Ready
            } else {
                Turn::Idle
            }
        });
        self.settle();
    }

    /// One turn of the host's loop: the app's tasks run, and the frames asked for are drawn a
    /// frame's time later.
    fn pump(&mut self) {
        self.shell.turn();
        self.shell.elapsed += FRAME_INTERVAL;
        self.shell.draw();
    }
}

/// Every element mounted and onstage, as a finder skipping offstage widgets walks them: none in
/// an `Offstage`, and none of a route kept alive under an opaque one.
pub(crate) fn onstage_elements(app: &mut App) -> Vec<AnyElement> {
    let Some(root) = WidgetsBinding::instance(app).root_element(app) else {
        return Vec::new();
    };
    std::iter::once(root)
        .chain(root.descendants(app, true))
        .collect()
}

/// Where `element` is drawn, in its view, when it is a box.
fn bounds(app: &App, element: AnyElement) -> Option<Rect> {
    let found = element.render_object(app)?.as_box()?;
    let size = found.size(app);
    let top_left = found.local_to_global(app, Offset::new(0.0, 0.0), None);
    Some(Rect::from_ltwh(
        top_left.dx(),
        top_left.dy(),
        size.width(),
        size.height(),
    ))
}

/// The text `element` shows, when it is a `Text` of plain text.
pub(crate) fn label_of(app: &App, element: AnyElement) -> Option<String> {
    downcast_widget::<Text>(element.widget(app).as_ref())?
        .data
        .clone()
}
