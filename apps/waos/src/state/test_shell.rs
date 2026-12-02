//! The app's state as it starts, on Waft's test platform, in the environment a test asks for
//! ([`Environment`]): the system the platform plays, which a desktop's windows or a phone's screen
//! go with, where WaOS shows its library, and the apps installed. Over it, WaOS's one startup kept
//! in memory, an engine whose views go where the app's window manager says, and the app's
//! entities as the app makes them: the apps' windows, the questions they put to their user, the
//! apps recording, the library, and the launcher or the deck's tabs that show it.
//!
//! The test plays the host. By default it draws nothing ([`TestShell::run_until`]): each turn
//! reports the windows made and closed, serves the vsyncs waited for and runs the app's tasks, the
//! test's clock moving to the next timer when nothing else is left, as a fake clock does
//! (Flutter's `FakeAsync.flushTimers`). So a test reads the shell's state (an entity's fields,
//! what the app asked Waft's mocks, what WaOS has), and its time is its own. A test of what needs
//! the widgets draws the frames the views ask for, as a host does
//! ([`TestShell::run_drawing_until`]): what reaches an app through its window's widget (a key, an
//! edit command, the close request, the window covered), and what shows (`TestPhone`, which
//! reads the widgets). A page's own rules are tests of the page over values (`ui::test_pages`).
//!
//! The invariant an editor could break: [`TestShell::run_until`] draws no frame, so a rule that
//! holds only once a frame has built the widgets belongs to a test that draws.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tokio::sync::watch;
use waft::ui::{
    Clipboard as WaftClipboard, CompositionLayer, Compositor, Dispatcher, EmbedderClient,
    FileDialogs as WaftFileDialogs, Frame, HardwareBuffer, HostWindow, MenuBar, MenuShortcut,
    Offset, PickedFile, Placement, Platform, PlatformRef, PopupMenus, Rect, RequestId, Scene,
    Screen, ScreenId, Screens, ShortcutModifiers, TargetPlatform, TrayIconEvent, TrayIconId,
    TrayIcons, View, ViewError, ViewFocusDirection, ViewFocusEvent, ViewFocusState, ViewHost,
    ViewId, ViewMetrics, ViewPadding, ViewRef, VsyncObserver, VsyncWaiter, WindowConfig, WindowRef,
};
use waft::{App, Context, Entity, Shell, run_widget};
use waft_cupertino::install_cupertino_icon_font;
use waft_test::{
    MockClipboard, MockFileDialogs, MockMenuBar, MockOpener, MockPopupMenus, MockTrayIcons,
    TestPlatform, TestView, TestWindow, TestWindows,
};
use waft_winui::install_icon_font;
use waos::packages::AppInMemory;
use waos::{
    WaOS, WaOSHandle,
    testing::InstalledInMemory,
    testing::Setup,
    testing::engine::{self, NoWindows},
    testing::installs,
    testing::packages::{icon, write_package},
};
use waos_engine::AppInstance;
use waos_package::{ProgramId, SigningKey};
use waos_program_window::{PromptPlacement, WaftCompositor, WindowRestoration};

use super::clipboard::Clipboard;
use super::deck::tabs::{DeckTabs, Tabs};
use super::file_dialogs::FileDialogs;
use super::launcher::Launcher;
use super::library::{Library, open_library, open_settings_when_asked, work};
use super::menus::Menus;
use super::native_code::NativeCode;
use super::prompts::WaosPrompts;
use super::questions::{self, AppPromptPlacement, Questions};
use super::recordings::{RecordingIndicator, Recordings};
use super::test_system::{Lines, run_heard};
use super::test_turns::{Turn, turn_until};
use super::waos_tray::WaosTray;
use super::{
    ViewWindows, bring_opened_programs_forward, in_one_window, listen_for_windows, phone_deck,
};
use crate::logic::command_line::LibraryPlace;
use crate::logic::machine_facts::{brightness, locales, screens};
use crate::logic::package_copies::PackageCopies;
use crate::logic::placement::WaosWindows;
use crate::logic::preferences::Preferences;
use crate::logic::program_faces::ProgramFaces;
use crate::logic::test_outputs::StatedOutputs;
use crate::logic::vsync_waiter::WaftVsync;
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy, WindowManager};
use crate::ui::deck::Deck;
use crate::ui::every_window::{every_window, program_windows};
use crate::ui::launcher::launcher_window;

/// A desktop's one screen, which every window is made on.
pub(crate) const SCREEN: ScreenId = ScreenId(1);

/// A desktop's screen frame, with a menu bar 33 points deep and a Dock keeping 70 along its
/// bottom.
pub(crate) const SCREEN_FRAME: Rect = Rect::from_ltwh(0.0, 0.0, 1728.0, 1117.0);
pub(crate) const VISIBLE_FRAME: Rect = Rect::from_ltrb(0.0, 33.0, 1728.0, 1047.0);

/// A phone's screen, in points, and what the system covers of it at the top and the bottom.
pub(crate) const PHONE_SCREEN: [f64; 2] = [390.0, 844.0];
pub(crate) const STATUS_BAR: f64 = 47.0;
pub(crate) const HOME_INDICATOR: f64 = 34.0;
pub(crate) const PHONE_PIXEL_RATIO: f64 = 3.0;

/// How far apart the frames are drawn, on the test's clock: a screen's sixty a second.
pub(crate) const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);

/// The number of a window the system brings back, out of the way of the screen's and the windows
/// made at requests.
const RESTORED_VIEW: u64 = 500;

/// The number of another window of WaOS's own the user opens, out of the way of the others.
const ANOTHER_WAOS_VIEW: u64 = 501;

/// The item the user chooses in every menu opened at a point or at a tray icon.
pub(crate) const CHOSEN: u32 = 40;

/// The key the menu bar takes when it is offered: `B`'s.
pub(crate) const TAKEN: MenuShortcut = MenuShortcut {
    key: 'b' as u64,
    modifiers: ShortcutModifiers {
        meta: false,
        control: false,
        alt: false,
        shift: false,
    },
};

/// What a test asks for: the machine its shell runs on, what WaOS shows there and what is
/// installed. [`Environment::desktop`] and [`Environment::phone`] start from what a desktop and a
/// phone have; a test changes the fields it cares about.
pub(crate) struct Environment {
    /// The system Waft's platform plays. A desktop's makes a window for each request on its one
    /// screen; iOS and Android give WaOS a phone's screen as its view, and Android and an iPad
    /// make a window for each request as well, their apps opening where the user chooses, as the
    /// app does there.
    pub(crate) system: TargetPlatform,
    /// Whether the platform makes a window of its own for each request: a desktop's and Android's,
    /// an iPad's where WaOS has more than one window ([`Environment::ipad`]), not an iPhone's.
    pub(crate) windows_on_request: bool,
    /// Where WaOS shows its library.
    pub(crate) library: LibraryPlacement,
    /// The apps installed, each a test app's component under an id and a name, from the test's
    /// build (`waos::testing::installs`), with a package's icon.
    pub(crate) installed: Vec<(&'static str, &'static str, &'static str)>,
    /// Whether the screens refresh, pacing the apps that draw; they never do unless a test asks,
    /// so an app drawing costs a test nothing.
    pub(crate) refreshes: bool,
    /// Waft's tray, as the test makes it of the mock's, whose icons offer both menus, as macOS's
    /// do, and whose menus answer [`CHOSEN`].
    pub(crate) tray: fn(MockTrayIcons) -> MockTrayIcons,
}

/// Where WaOS shows its library.
pub(crate) enum LibraryPlacement {
    /// Nowhere: the apps' windows and their questions alone.
    Nowhere,
    /// Where the app shows it in `place`: the launcher, summoned at launch or closed, or a
    /// phone's deck.
    At(LibraryPlace),
}

impl Environment {
    /// macOS's desktop, its library nowhere, nothing installed.
    pub(crate) fn desktop() -> Environment {
        Environment {
            system: TargetPlatform::MacOS,
            windows_on_request: true,
            library: LibraryPlacement::Nowhere,
            installed: Vec::new(),
            refreshes: false,
            tray: |tray| tray,
        }
    }

    /// A phone of `system`, iOS's or Android's, its library in the deck, with `installed`.
    pub(crate) fn phone(
        system: TargetPlatform,
        installed: &[(&'static str, &'static str, &'static str)],
    ) -> Environment {
        Environment {
            system,
            windows_on_request: system == TargetPlatform::Android,
            library: LibraryPlacement::At(LibraryPlace::Phone),
            installed: installed.to_vec(),
            ..Environment::desktop()
        }
    }

    /// An iPad with `installed`, its library in the deck, where WaOS has more than one window, so
    /// each app's window is a window scene of its own until the user shows apps inside WaOS.
    pub(crate) fn ipad(installed: &[(&'static str, &'static str, &'static str)]) -> Environment {
        Environment {
            windows_on_request: true,
            ..Environment::phone(TargetPlatform::IOS, installed)
        }
    }

    /// macOS's desktop with the library in the launcher, summoned at launch or closed as `place`
    /// says.
    pub(crate) fn launcher(place: LibraryPlace) -> Environment {
        Environment {
            library: LibraryPlacement::At(place),
            ..Environment::desktop()
        }
    }

    fn is_phone(&self) -> bool {
        matches!(self.system, TargetPlatform::IOS | TargetPlatform::Android)
    }

    /// Whether the user chooses the container apps open in, as on Android and an iPad: a phone
    /// whose platform makes a window for each request.
    fn apps_open_as_chosen(&self) -> bool {
        self.is_phone() && self.windows_on_request
    }

    /// The container every app opens in, as the app's `system_container` says it.
    fn system_container(&self) -> Option<LaunchContainer> {
        if self.apps_open_as_chosen() {
            return None;
        }
        match self.library {
            LibraryPlacement::At(LibraryPlace::Phone) => Some(LaunchContainer::Tab),
            _ => Some(LaunchContainer::Window),
        }
    }
}

/// The app's state as it starts in a test's [`Environment`], with the app's tasks run as a host
/// runs them, and no frame drawn.
pub(crate) struct TestShell {
    pub(crate) shell: Shell,
    pub(crate) platform: Rc<ShellPlatform>,
    /// A handle of WaOS, which the app was started over.
    pub(crate) waos: WaOSHandle,
    /// WaOS, which the shell keeps and lets go of as it ends.
    _owner: WaOS,
    /// The installed apps, kept in memory, which a test adds to.
    installed: InstalledInMemory,
    /// What WaOS asks its user through, for a test to ask as an app's permissions do.
    pub(crate) prompts: Arc<WaosPrompts>,
    pub(crate) view_windows: Entity<ViewWindows>,
    pub(crate) questions: Entity<Questions>,
    pub(crate) library: Entity<Library>,
    launcher: Option<Entity<Launcher>>,
    tabs: Option<Entity<Tabs>>,
    /// How many of the windows made the app has heard of, and which closed ones.
    reported_made: usize,
    reported_closed: Vec<ViewId>,
    /// The test's clock, as the host tells the app it.
    pub(crate) elapsed: Duration,
    /// Where the app instances' tasks run.
    work: Arc<tokio::runtime::Runtime>,
    pub(crate) folder: TempDir,
    pub(crate) key: SigningKey,
}

/// What the app made as it started, kept for the test.
struct Started {
    view_windows: Entity<ViewWindows>,
    questions: Entity<Questions>,
    library: Entity<Library>,
    launcher: Option<Entity<Launcher>>,
    tabs: Option<Entity<Tabs>>,
}

impl TestShell {
    /// The app as it starts in `environment`, its first tasks run.
    pub(crate) fn start(environment: Environment) -> TestShell {
        let folder = tempfile::tempdir().unwrap();
        let platform = Rc::new(ShellPlatform::new(&environment, &folder));
        let work = work().unwrap();
        let installed = InstalledInMemory::default();
        for (component, id, name) in &environment.installed {
            installed.put(built_app(component, id, name));
        }
        let setup = Setup::for_tests(folder.path(), installed.stores(), work.handle().clone());
        let served = Clipboard::of(platform.as_ref());
        let menus = Menus::of(platform.as_ref());
        let file_dialogs = FileDialogs::of(platform.as_ref());
        let owner = waos::testing::start(
            setup,
            waos_engine::Device {
                clipboard: served.as_ref().map(Clipboard::shell),
                audio: Some(Box::new(StatedOutputs)),
                fonts: Some(waos_local::LocalCapabilities::new().fonts()),
                locales: watch::channel(locales(platform.as_ref())).1,
                time_zone: watch::channel(crate::os::time_zone()).1,
                brightness: watch::channel(brightness(platform.as_ref())).1,
                ..waos_engine::Device::default()
            },
        );
        let waos = owner.handle();
        let (prompts, prompted) = WaosPrompts::new();
        let prompts = Arc::new(prompts);
        let policy = PlacementPolicy::new(environment.system_container(), LaunchContainer::Window);
        let (own_windows, window_requests) =
            WaosWindows::new(ProgramFaces::new(waos.clone(), None));
        let (tabs_on_request, tab_requests) = DeckTabs::new();
        let (indicator, recording_changes) = RecordingIndicator::new();
        let vsync: Box<dyn waos_engine::VsyncWaiter> = if environment.refreshes {
            Box::new(WaftVsync::new(
                Arc::clone(&platform.vsync) as Arc<dyn VsyncWaiter>
            ))
        } else {
            Box::new(engine::NoRefreshes)
        };
        let shell = waos_engine::Shell {
            views: Box::new(WindowManager {
                policy: policy.clone(),
                tabs: Box::new(tabs_on_request),
                windows: Box::new(own_windows),
            }),
            vsync,
            screens: watch::channel(screens(platform.as_ref())).1,
            compositor: Some(Box::new(WaftCompositor::new(
                Arc::clone(&platform.compositor) as Arc<dyn Compositor>,
            ))),
            // An app's menu bar is its app's, never WaOS's own windows'.
            menu_bar: None,
            context_menus: menus.context_menus(),
            tray_icons: menus.tray_icons(),
            file_dialogs: file_dialogs.as_ref().map(FileDialogs::shell),
            prompts: Box::new(Arc::clone(&prompts)),
            recording_indicator: Some(Box::new(indicator)),
            ..engine::shell(Arc::new(NoWindows))
        };
        owner.set_shell(shell).expect("WaOS's one shell");
        let preferences_file = folder.path().join("preferences.toml");
        let copies = PackageCopies::clear(folder.path().join("package-copies")).unwrap();
        let kept = Rc::new(RefCell::new(None));
        let (started, opened_over) = (Rc::clone(&kept), waos.clone());
        let library_shown = environment.library;
        let library_work = Arc::clone(&work);
        let shell = Shell::new(Rc::clone(&platform) as PlatformRef, move |app| {
            if let Some(served) = served {
                served.serve(app);
            }
            let view_windows = listen_for_windows(app, window_requests);
            let prompt_windows = questions::prompt_windows(
                app,
                view_windows.clone(),
                ProgramFaces::new(opened_over.clone(), None),
            );
            let in_one_window =
                matches!(library_shown, LibraryPlacement::At(place) if in_one_window(place));
            let deck_tabs = in_one_window
                .then(|| Tabs::listen(app, opened_over.clone(), policy.clone(), tab_requests));
            let places = Rc::new(AppPromptPlacement::new(
                app,
                Rc::clone(&prompt_windows),
                view_windows.clone(),
                deck_tabs.clone(),
                policy.clone(),
            ));
            let placement = Rc::clone(&places) as Rc<dyn PromptPlacement>;
            let questions =
                Questions::listen(app, prompted.questions, placement, opened_over.clone());
            let recordings = Recordings::listen(app, recording_changes, opened_over.clone());
            let preferences = app.new_entity(|_| Preferences::open(preferences_file));
            let native_code = NativeCode::follow(app, None, false, preferences.clone());
            let library = open_library(
                app,
                opened_over.clone(),
                copies,
                policy.clone(),
                preferences.clone(),
                library_work,
                native_code.clone(),
            )
            .expect("WaOS runs");
            open_settings_when_asked(app, &library, prompted.settings);
            bring_opened_programs_forward(app, &library, &view_windows);
            let mut launcher = None;
            let mut tabs = None;
            let library_window = match library_shown {
                LibraryPlacement::Nowhere => None,
                LibraryPlacement::At(LibraryPlace::Phone) => {
                    tabs = deck_tabs.clone();
                    let deck = Deck {
                        tabs: deck_tabs.expect("the deck's tabs, in a phone's place"),
                        library: library.clone(),
                        recordings,
                        prompts: Rc::clone(&prompt_windows),
                        native_code,
                    };
                    Some(phone_deck(app, deck, &view_windows))
                }
                LibraryPlacement::At(place) => {
                    let shown = Launcher::new(app, &library, &preferences, view_windows.clone());
                    WaosTray::follow(app, &preferences, &shown);
                    shown.update(app, |shown, cx| {
                        if place == LibraryPlace::Launcher {
                            shown.summoned("WaOS started", cx);
                        } else {
                            shown.started_closed(cx);
                        }
                    });
                    launcher = Some(shown.clone());
                    Some(launcher_window(&shown, &library, &recordings))
                }
            };
            let program_windows = program_windows(&view_windows, &prompt_windows);
            run_widget(
                app,
                every_window(library_window, program_windows, prompt_windows, None),
            );
            install_icon_font(app);
            install_cupertino_icon_font(app);
            menus.serve(app, view_windows.clone());
            if let Some(file_dialogs) = file_dialogs {
                file_dialogs.serve(app, view_windows.clone(), places, None);
            }
            *started.borrow_mut() = Some(Started {
                view_windows,
                questions,
                library,
                launcher,
                tabs,
            });
        });
        let Started {
            view_windows,
            questions,
            library,
            launcher,
            tabs,
        } = kept.borrow_mut().take().expect("the app started");
        let mut started = TestShell {
            shell,
            platform,
            waos,
            _owner: owner,
            installed,
            prompts,
            view_windows,
            questions,
            library,
            launcher,
            tabs,
            reported_made: 0,
            reported_closed: Vec::new(),
            elapsed: Duration::ZERO,
            work,
            folder,
            key: SigningKey::generate(),
        };
        started.turn();
        started
    }

    /// The launcher, where the environment shows the library in it.
    pub(crate) fn launcher(&self) -> Entity<Launcher> {
        self.launcher.clone().expect("the library in the launcher")
    }

    /// The deck's tabs, where the environment shows the library in a phone's deck.
    pub(crate) fn tabs(&self) -> Entity<Tabs> {
        self.tabs.clone().expect("the library in a phone's deck")
    }

    /// What `read` answers of `entity`.
    pub(crate) fn read<E: 'static, R>(&self, entity: &Entity<E>, read: impl FnOnce(&E) -> R) -> R {
        read(entity.read(&self.shell.app()))
    }

    /// `act` on `entity`, as the user or the system does, and the tasks it makes ready run.
    pub(crate) fn update<E: 'static, R>(
        &mut self,
        entity: &Entity<E>,
        act: impl FnOnce(&mut E, &mut Context<E>) -> R,
    ) -> R {
        let answer = entity.update(&mut self.shell.app(), act);
        self.turn();
        answer
    }

    /// What `read` answers of the library, which reads what it holds of the app's in `App`.
    pub(crate) fn read_library<R>(&self, read: impl FnOnce(&Library, &App) -> R) -> R {
        let app = self.shell.app();
        read(self.library.read(&app), &app)
    }

    /// `act` on the library, as the user does on its pages.
    pub(crate) fn update_library<R>(
        &mut self,
        act: impl FnOnce(&mut Library, &mut Context<Library>) -> R,
    ) -> R {
        let library = self.library.clone();
        self.update(&library, act)
    }

    /// Adds the test app at `component` as the app `id`, named `name`, from the test's build.
    pub(crate) fn install(&self, component: &str, id: &str, name: &str) {
        self.installed.put(built_app(component, id, name));
    }

    /// A package of `id` at `version`, named `name`, made of `component`, signed with the test's
    /// key and written to the test's folder.
    pub(crate) fn package(&self, id: &str, name: &str, version: &str, component: &[u8]) -> PathBuf {
        let packages = self.folder.path().join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        write_package(&packages, id, name, version, component, &self.key)
    }

    /// Runs the test app at `component` as the app `dev.example.` and its file's name, named that
    /// name, its output into `output`.
    pub(crate) fn run(&self, component: &str, output: &Arc<Lines>) -> AppInstance {
        let stem = std::path::Path::new(component)
            .file_stem()
            .expect("a component's file")
            .to_string_lossy()
            .replace(['-', '_'], "");
        let mut name = stem.clone();
        name[..1].make_ascii_uppercase();
        self.run_as(component, &format!("dev.example.{stem}"), &name, output)
    }

    /// Runs the test app at `component` as the app `id`, named `name`, installed from the test's
    /// build and opened as a developer opens it, with the store's settings for it, which start as
    /// the design's defaults, and its own folders, its output into `output`.
    pub(crate) fn run_as(
        &self,
        component: &str,
        id: &str,
        name: &str,
        output: &Arc<Lines>,
    ) -> AppInstance {
        self.install(component, id, name);
        let host = self.platform.inner.dispatcher();
        let app = id.parse().expect("an id");
        run_heard(&self.waos, self.work.handle(), &app, output, host)
    }

    /// The app `id` running; none where it does not run.
    pub(crate) fn instance(&self, id: &str) -> Option<AppInstance> {
        let id: ProgramId = id.parse().unwrap();
        self.waos.apps().unwrap().instance(&id)
    }

    /// Whether the app `id` runs.
    pub(crate) fn runs(&self, id: &str) -> bool {
        self.instance(id).is_some()
    }

    /// Plays the host until `done`, failing after `WITHIN`: a turn follows at once while the app
    /// has a window, a vsync or a timer to turn for, and otherwise once a task wakes it.
    #[track_caller]
    pub(crate) fn run_until(&mut self, what: &str, done: impl Fn(&TestShell) -> bool) {
        let platform = Rc::clone(&self.platform);
        turn_until(&platform.inner, what, || {
            if done(self) {
                return Turn::Done;
            }
            self.turn();
            if done(self) {
                Turn::Done
            } else if self.has_turns_to_take() {
                Turn::Ready
            } else if let Some(due) = self.next_timer() {
                self.elapsed = self.elapsed.max(due);
                Turn::Ready
            } else {
                Turn::Idle
            }
        });
    }

    /// Plays the host as [`run_until`](Self::run_until) does, drawing the frame each view asks
    /// for, a screen's refresh apart on the test's clock: for a test of what needs the widgets,
    /// which a frame builds.
    #[track_caller]
    pub(crate) fn run_drawing_until(&mut self, what: &str, done: impl Fn(&TestShell) -> bool) {
        let platform = Rc::clone(&self.platform);
        turn_until(&platform.inner, what, || {
            if done(self) {
                return Turn::Done;
            }
            self.turn();
            self.elapsed += FRAME_INTERVAL;
            self.draw();
            if done(self) {
                Turn::Done
            } else if self.has_turns_to_draw() {
                Turn::Ready
            } else {
                Turn::Idle
            }
        });
    }

    /// Draws the frames the views ask for, a screen's refresh apart on the test's clock, until
    /// none asks for another, as Flutter's `pumpAndSettle`: the widgets are built for what the
    /// app has now.
    pub(crate) fn settle(&mut self) {
        self.run_drawing_until("the views ask for no frame", |shell| {
            shell.platform.inner.frame_requests().is_empty()
        });
    }

    /// Draws the frame each view asked for, at the test's clock. Whether one was asked for.
    pub(crate) fn draw(&mut self) -> bool {
        let views = self.platform.inner.take_frame_requests();
        let asked = !views.is_empty();
        if asked {
            self.shell.frame(
                &views,
                Frame {
                    elapsed: self.elapsed,
                    vsync: None,
                },
            );
        }
        asked
    }

    /// Plays the host until the app `id`, started, waits on nothing it can do: an app that reads
    /// its views at its start has read them, so a view taken away after is one it heard of.
    pub(crate) fn run_until_idle(&mut self, id: &str) {
        let instance = self.instance(id).expect("it runs");
        let idle = super::test_turns::wake_once(
            async move { instance.idle().await },
            self.platform.inner.dispatcher(),
        );
        self.run_until("the app waits on nothing", |_| {
            idle.load(std::sync::atomic::Ordering::Acquire)
        });
    }

    /// Whether the host's loop has something to turn for without a wake: a window made or closed
    /// that the app has not heard of, or a vsync waited for.
    fn has_turns_to_take(&self) -> bool {
        let made = self.platform.windows.made();
        made.len() > self.reported_made
            || made.iter().any(|window| {
                window.closes() > 0 && !self.reported_closed.contains(&window.test_view().id())
            })
            || self.platform.vsync.is_waited_for()
    }

    /// Whether the host's loop, drawing, has something to turn for without a wake: a frame asked
    /// for, a window made or closed that the app has not heard of, a vsync waited for, or a timer,
    /// which the frames' time brings due.
    pub(crate) fn has_turns_to_draw(&self) -> bool {
        self.has_turns_to_take()
            || !self.platform.inner.frame_requests().is_empty()
            || self.next_timer().is_some()
    }

    /// When on the test's clock the timer the app waits for next is due; none while none waits.
    fn next_timer(&self) -> Option<Duration> {
        let due = self.platform.inner.wakes().last().copied().flatten()?;
        let origin = Platform::now(&self.platform.inner) - self.platform.inner.elapsed();
        Some(due.saturating_duration_since(origin))
    }

    /// One turn of the host's loop, drawing nothing: the windows made and closed are reported,
    /// the vsyncs waited for come, and the app's tasks run at the test's clock.
    pub(crate) fn turn(&mut self) {
        let made = self.platform.windows.made();
        for window in &made[self.reported_made..] {
            self.shell.view_added(window.test_view().id());
        }
        self.reported_made = made.len();
        for window in &made {
            let view = window.test_view().id();
            if window.closes() > 0 && !self.reported_closed.contains(&view) {
                self.reported_closed.push(view);
                self.shell.view_removed(view);
            }
        }
        self.platform.vsync.serve(Instant::now());
        self.shell.wake(self.elapsed);
    }

    /// The windows made so far, in the order they were asked for.
    pub(crate) fn windows(&self) -> Vec<Rc<TestWindow>> {
        self.platform.windows.made()
    }

    pub(crate) fn windows_made(&self) -> usize {
        self.platform.windows.made().len()
    }

    /// The windows made at the app `id`'s requests and still open, in the order they were asked
    /// for.
    pub(crate) fn windows_of(&self, id: &str) -> Vec<Rc<TestWindow>> {
        (self.platform.windows.made().into_iter())
            .filter(|window| window.closes() == 0)
            .filter(|window| {
                let data = window.test_view().initial_data().unwrap_or_default();
                WindowRestoration::of(&data).is_some_and(|named| named.program == id)
            })
            .collect()
    }

    /// The window of `view` gained or lost the focus, as the host reports it.
    pub(crate) fn focus(&mut self, view: ViewId, focused: bool) {
        let state = if focused {
            ViewFocusState::Focused
        } else {
            ViewFocusState::Unfocused
        };
        self.shell.view_focus_changed(ViewFocusEvent {
            view_id: view,
            state,
            direction: ViewFocusDirection::Undefined,
        });
        self.turn();
    }

    /// The window of the first view made has the focus, as Waft reports it.
    pub(crate) fn focus_first_window(&mut self) {
        let view = self.platform.windows.made()[0].test_view().id();
        self.focus(view, true);
    }

    /// The user asked to close the window of `view`, as with the system's close command.
    pub(crate) fn request_close(&mut self, view: ViewId) {
        self.shell.view_close_requested(view);
        self.turn();
    }

    /// The user's Back in `view`, as Waft's Android host sends it for the back button and the
    /// back gesture: answers whether the app handled it, where the host would otherwise hand it to
    /// the system.
    pub(crate) fn back_in(&mut self, view: ViewId) -> bool {
        let handled = self.shell.pop_route(view);
        self.turn();
        handled
    }

    /// The tray icon `icon` was clicked, as the host reports it.
    pub(crate) fn click_tray_icon(&mut self, icon: TrayIconId) {
        let at = Offset::new(1000.0, 10.0);
        self.shell
            .tray_icon_event(icon, TrayIconEvent::Activated { position: at });
        self.turn();
    }

    /// The user asked for the menu of the tray icon `icon`, as Windows' right click does, as the
    /// host reports it.
    pub(crate) fn request_tray_icon_menu(&mut self, icon: TrayIconId) {
        let at = Offset::new(1000.0, 10.0);
        self.shell
            .tray_icon_event(icon, TrayIconEvent::ContextMenuRequested { position: at });
        self.turn();
    }

    /// Another app copies `text`, and Waft says the clipboard changed.
    pub(crate) fn copied_elsewhere(&mut self, text: &str) {
        self.platform
            .clipboard
            .set_clipboard_data(Some(text.to_owned()));
        self.shell.clipboard_changed();
    }

    /// The system brings back a window whose view carries `initial_data`, as Android brings back
    /// a task from Recents: the window, its view given to the app, which hears of it.
    pub(crate) fn restore_window(&mut self, initial_data: &str) -> Rc<TestWindow> {
        let [width, height] = PHONE_SCREEN.map(|points| points * PHONE_PIXEL_RATIO);
        let view = TestView::with_pixel_ratio(width, height, PHONE_PIXEL_RATIO)
            .with_id(ViewId(RESTORED_VIEW))
            .with_initial_data(initial_data);
        let window = TestWindow::around(view, WindowConfig::default());
        self.platform
            .inner
            .give_view(Rc::clone(window.test_view()) as ViewRef);
        self.shell.view_added(ViewId(RESTORED_VIEW));
        self.turn();
        window
    }

    /// WaOS's own window, the deck's, which counts what WaOS asks of it: on Android and an iPad,
    /// whose screen is in one; panics on an iPhone or a desktop, which give it none.
    pub(crate) fn waos_window(&self) -> Rc<TestWindow> {
        let screen = self
            .platform
            .phone_screen
            .as_ref()
            .expect("a phone's screen");
        screen
            .view
            .test_window()
            .expect("WaOS's view is in a window here")
    }

    /// The user opens another window of WaOS's own, as iPadOS's New Window does: a view the
    /// platform gives carrying nothing.
    pub(crate) fn open_another_waos_window(&mut self) -> Rc<TestWindow> {
        let [width, height] = PHONE_SCREEN.map(|points| points * PHONE_PIXEL_RATIO);
        let view = TestView::with_pixel_ratio(width, height, PHONE_PIXEL_RATIO)
            .with_id(ViewId(ANOTHER_WAOS_VIEW));
        let window = TestWindow::around(view, WindowConfig::default());
        self.platform
            .inner
            .give_view(Rc::clone(window.test_view()) as ViewRef);
        self.shell.view_added(ViewId(ANOTHER_WAOS_VIEW));
        self.turn();
        window
    }

    /// The user swipes `window`'s card away, as Android's Recents removes its task: the window is
    /// closed and its view goes.
    pub(crate) fn swipe_away(&mut self, window: &TestWindow) {
        let view = window.test_view().id();
        HostWindow::close(window);
        self.platform.inner.take_view(view);
        self.shell.view_removed(view);
        self.turn();
    }
}

/// The test app at `component` as the app `id`, named `name`, from the test's build, with a
/// package's icon.
fn built_app(component: &str, id: &str, name: &str) -> AppInMemory {
    AppInMemory {
        icon: Some(Arc::from(icon())),
        ..installs::built_app(component, id, name)
    }
}

impl Drop for TestShell {
    fn drop(&mut self) {
        self.work
            .block_on(waos::testing::stop_every_app(&self.waos));
    }
}

/// Waft's test platform as an environment has it: on a desktop, windows made on request on its
/// one screen, which keeps a Dock and has no pointer over it; on a phone, the phone's screen given
/// to WaOS as its view, and on Android windows made on request too. Either way a clipboard in
/// memory, a menu bar, context menus that answer [`CHOSEN`], a tray whose menus answer the same,
/// file dialogs that answer what the test gives, an opener, Waft's test font and GPU, a compositor
/// of the tests' own and the screens' vsyncs.
pub(crate) struct ShellPlatform {
    pub(crate) inner: TestPlatform,
    pub(crate) windows: Rc<TestWindows>,
    /// The phone's screen, on a phone.
    pub(crate) phone_screen: Option<Rc<PhoneScreen>>,
    /// The window the phone's screen is in, where the phone gives WaOS's view one, which the
    /// platform keeps as a host keeps its windows; the screen's view answers it.
    _phone_window: Option<Rc<TestWindow>>,
    pub(crate) compositor: Arc<TestCompositor>,
    pub(crate) vsync: Arc<TestVsync>,
    pub(crate) clipboard: MockClipboard,
    pub(crate) menu_bar: MockMenuBar,
    pub(crate) popup_menus: MockPopupMenus,
    pub(crate) tray: MockTrayIcons,
    /// Dialogs that answer each in turn with the paths `dialog_answers` holds, and cancel once
    /// none is left.
    pub(crate) file_dialogs: MockFileDialogs,
    pub(crate) dialog_answers: Rc<RefCell<VecDeque<PathBuf>>>,
    /// Whether the platform has a desktop's screen.
    desktop: bool,
}

impl ShellPlatform {
    fn new(environment: &Environment, folder: &TempDir) -> ShellPlatform {
        let desktop = !environment.is_phone();
        let windows = Rc::new(if desktop {
            TestWindows::new().on_screen(SCREEN)
        } else {
            TestWindows::new()
        });
        let clipboard =
            MockClipboard::new().with_promised_files_folder(folder.path().join("pasted"));
        let menu_bar = MockMenuBar::new().taking([TAKEN]);
        let popup_menus = MockPopupMenus::new().answering(Some(CHOSEN));
        let tray = (environment.tray)(MockTrayIcons::new().answering(Some(CHOSEN)));
        let dialog_answers = Rc::new(RefCell::new(VecDeque::new()));
        let answers = Rc::clone(&dialog_answers);
        let file_dialogs = MockFileDialogs::new().answering(move || {
            answers
                .borrow_mut()
                .pop_front()
                .map(PickedFile::Path)
                .into_iter()
                .collect()
        });
        let mut inner = TestPlatform::new()
            .on(environment.system)
            .with_gpu()
            .with_clipboard(Rc::new(clipboard.clone()))
            .with_menu_bar(Rc::new(menu_bar.clone()))
            .with_popup_menus(Rc::new(popup_menus.clone()))
            .with_tray_icons(Rc::new(tray.clone()))
            .with_file_dialogs(Rc::new(file_dialogs.clone()))
            .with_opener(Rc::new(MockOpener::new()));
        let (phone_screen, phone_window) = if desktop {
            (None, None)
        } else {
            let (screen, window) = PhoneScreen::new(environment.windows_on_request);
            (Some(Rc::new(screen)), window)
        };
        if let Some(screen) = &phone_screen {
            inner = inner.with_view(Rc::clone(screen) as ViewRef);
        }
        if environment.windows_on_request {
            inner = inner.with_windows(Rc::clone(&windows));
        }
        let compositor = Arc::new(TestCompositor {
            layers: Arc::default(),
            host: inner.dispatcher(),
        });
        let vsync = Arc::new(TestVsync {
            waiting: Mutex::default(),
            host: inner.dispatcher(),
        });
        ShellPlatform {
            inner,
            windows,
            phone_screen,
            _phone_window: phone_window,
            compositor,
            vsync,
            clipboard,
            menu_bar,
            popup_menus,
            tray,
            file_dialogs,
            dialog_answers,
            desktop,
        }
    }
}

impl Platform for ShellPlatform {
    fn target_platform(&self) -> TargetPlatform {
        self.inner.target_platform()
    }

    fn request_frame(&self, view: ViewId) {
        self.inner.request_frame(view);
    }

    fn now(&self) -> waft::ui::Instant {
        self.inner.now()
    }

    fn dispatcher(&self) -> Arc<dyn Dispatcher> {
        self.inner.dispatcher()
    }

    fn views(&self) -> Vec<ViewRef> {
        self.inner.views()
    }

    fn view(&self, id: ViewId) -> Option<ViewRef> {
        self.inner.view(id)
    }

    fn request_view(
        &self,
        config: WindowConfig,
        initial_data: Option<String>,
    ) -> Result<RequestId, ViewError> {
        self.inner.request_view(config, initial_data)
    }

    fn compositor(&self) -> Option<Arc<dyn Compositor>> {
        Some(Arc::clone(&self.compositor) as Arc<dyn Compositor>)
    }

    fn vsync_waiter(&self) -> Option<Arc<dyn VsyncWaiter>> {
        Some(Arc::clone(&self.vsync) as Arc<dyn VsyncWaiter>)
    }

    fn screens(&self) -> Option<&dyn Screens> {
        self.desktop.then_some(self as &dyn Screens)
    }

    fn font_source(&self) -> Option<Box<dyn waft::ui::FontSource>> {
        self.inner.font_source()
    }

    fn open_image_codec(&self, bytes: Arc<[u8]>) -> waft::ui::ImageCodecFuture {
        self.inner.open_image_codec(bytes)
    }

    fn import_pixels(&self, pixels: waft::ui::valo::PixelBuffer) -> Option<waft::ui::Image> {
        self.inner.import_pixels(pixels)
    }

    fn picture_to_image_sync(
        &self,
        picture: &waft::ui::Picture,
        width: u32,
        height: u32,
    ) -> Option<waft::ui::Image> {
        self.inner.picture_to_image_sync(picture, width, height)
    }

    fn read_image_pixels(
        &self,
        image: &waft::ui::Image,
    ) -> waft::ui::image_codecs::ImageFuture<waft::ui::valo::PixelBuffer> {
        self.inner.read_image_pixels(image)
    }

    fn clipboard(&self) -> Option<&dyn WaftClipboard> {
        self.inner.clipboard()
    }

    fn menu_bar(&self) -> Option<&dyn MenuBar> {
        self.inner.menu_bar()
    }

    fn popup_menus(&self) -> Option<&dyn PopupMenus> {
        self.inner.popup_menus()
    }

    fn tray_icons(&self) -> Option<&dyn TrayIcons> {
        self.inner.tray_icons()
    }

    fn opener(&self) -> Option<&dyn waft::ui::Opener> {
        self.inner.opener()
    }

    fn file_dialogs(&self) -> Option<&dyn WaftFileDialogs> {
        self.inner.file_dialogs()
    }
}

/// A desktop's one screen, at 1x.
impl Screens for ShellPlatform {
    fn screens(&self) -> Vec<Screen> {
        vec![Screen {
            id: SCREEN,
            name: "Test Display".to_owned(),
            frame: SCREEN_FRAME,
            visible_frame: VISIBLE_FRAME,
            scale: 1.0,
            refresh_rate: Some(60.0),
        }]
    }

    fn pointer_location(&self) -> Option<Offset> {
        None
    }
}

/// A phone's screen: a test view whose size, and what the system covers of it and takes swipes
/// on, the test sets.
pub(crate) struct PhoneScreen {
    /// The screen's view, in a window where the phone gives WaOS's view one, as Android's task
    /// and an iPad's window scene are; in none on an iPhone.
    pub(crate) view: Rc<TestView>,
    /// In points: the system's bars at the top and the bottom, and the keyboard.
    pub(crate) top_padding: Cell<f64>,
    pub(crate) bottom_padding: Cell<f64>,
    pub(crate) keyboard: Cell<f64>,
    /// In points: the system's gesture zone along the bottom, none as on an iPhone.
    pub(crate) bottom_gesture_inset: Cell<f64>,
}

impl PhoneScreen {
    /// A phone's screen, and the window its view is in where `in_a_window`, which whoever keeps
    /// the screen keeps.
    fn new(in_a_window: bool) -> (PhoneScreen, Option<Rc<TestWindow>>) {
        let view = TestView::with_pixel_ratio(
            PHONE_SCREEN[0] * PHONE_PIXEL_RATIO,
            PHONE_SCREEN[1] * PHONE_PIXEL_RATIO,
            PHONE_PIXEL_RATIO,
        );
        let (view, window) = if in_a_window {
            let window = TestWindow::around(view, WindowConfig::default());
            (Rc::clone(window.test_view()), Some(window))
        } else {
            (Rc::new(view), None)
        };
        let screen = PhoneScreen {
            view,
            top_padding: Cell::new(STATUS_BAR),
            bottom_padding: Cell::new(HOME_INDICATOR),
            keyboard: Cell::new(0.0),
            bottom_gesture_inset: Cell::new(0.0),
        };
        (screen, window)
    }
}

impl View for PhoneScreen {
    fn id(&self) -> ViewId {
        self.view.id()
    }

    /// The test view's, with the system's bars as padding, less what the keyboard covers of the
    /// bottom one, as a phone reports them, and the system's gesture zone along the bottom.
    fn metrics(&self) -> ViewMetrics {
        let in_pixels = |points: f64| points * PHONE_PIXEL_RATIO;
        let (top, bottom, keyboard) = (
            in_pixels(self.top_padding.get()),
            in_pixels(self.bottom_padding.get()),
            in_pixels(self.keyboard.get()),
        );
        let covered = |bottom: f64| ViewPadding {
            left: 0.0,
            top,
            right: 0.0,
            bottom,
        };
        ViewMetrics {
            padding: covered((bottom - keyboard).max(0.0)),
            view_padding: covered(bottom),
            view_insets: ViewPadding {
                bottom: keyboard,
                ..ViewPadding::ZERO
            },
            system_gesture_insets: ViewPadding {
                bottom: in_pixels(self.bottom_gesture_inset.get()),
                ..ViewPadding::ZERO
            },
            ..self.view.metrics()
        }
    }

    fn present(&self, scene: Arc<Scene>, size: waft::Size) {
        self.view.present(scene, size);
    }

    fn host(&self) -> &dyn ViewHost {
        self.view.host()
    }

    fn window(&self) -> Option<WindowRef> {
        self.view.window()
    }
}

/// The screens' vsyncs: every wait is served at the host's next turn, which the wait wakes the
/// app for, as a screen's refresh does.
pub(crate) struct TestVsync {
    waiting: Mutex<Vec<Weak<dyn VsyncObserver>>>,
    host: Arc<dyn Dispatcher>,
}

impl TestVsync {
    /// Whether a vsync is waited for.
    fn is_waited_for(&self) -> bool {
        !self.waiting.lock().unwrap().is_empty()
    }

    /// Every vsync waited for comes, at `at`, on this thread: the main one, its picture expected
    /// on screen at the same moment.
    fn serve(&self, at: Instant) {
        let waiting = std::mem::take(&mut *self.waiting.lock().unwrap());
        for observer in waiting.iter().filter_map(Weak::upgrade) {
            observer.vsync(at, at);
        }
    }
}

impl VsyncWaiter for TestVsync {
    fn next_vsync(&self, _screen: ScreenId, observer: Weak<dyn VsyncObserver>) {
        self.waiting.lock().unwrap().push(observer);
        self.host.wake_now();
    }
}

/// Composition layers that show nothing: each counts the hardware buffers it is shown, lets go of
/// each buffer at once, and wakes the test's host, which a test waiting for a present turns for.
pub(crate) struct TestCompositor {
    /// Each layer made, in order.
    layers: Arc<Mutex<Vec<Arc<TestLayer>>>>,
    host: Arc<dyn Dispatcher>,
}

impl TestCompositor {
    /// How many hardware buffers the layers have been shown.
    pub(crate) fn presents(&self) -> usize {
        (self.layers.lock().unwrap().iter())
            .map(|layer| layer.presents.load(Ordering::SeqCst))
            .sum()
    }
}

impl Compositor for TestCompositor {
    fn make_layer(&self, _opaque: bool) -> Arc<dyn CompositionLayer> {
        let layer = Arc::new(TestLayer {
            presents: AtomicUsize::new(0),
            host: Arc::clone(&self.host),
        });
        self.layers.lock().unwrap().push(Arc::clone(&layer));
        layer
    }

    fn accepted_buffers(&self) -> waft::ui::AcceptedBuffers {
        waft::ui::AcceptedBuffers::default()
    }
}

struct TestLayer {
    presents: AtomicUsize,
    host: Arc<dyn Dispatcher>,
}

impl CompositionLayer for TestLayer {
    fn present(
        &self,
        buffer: Arc<dyn HardwareBuffer>,
        _children: Vec<(Arc<dyn CompositionLayer>, Placement)>,
        released: Box<dyn FnOnce() + Send + Sync>,
    ) {
        self.presents.fetch_add(1, Ordering::SeqCst);
        drop(buffer);
        released();
        self.host.wake_now();
    }

    /// Nothing: each buffer is let go of as it is presented.
    fn current_picture(&self) -> Option<waft::ui::LayerPicture> {
        None
    }
}
