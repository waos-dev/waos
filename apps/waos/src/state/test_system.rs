//! The app over a system of Waft's test platform, for what the programs reach of the system
//! through it: the opener, the notifications, the compositor, the players, the reading of media,
//! the frame readers and the cameras the test gives the platform, served to the engine as the app serves them, with the
//! app's indicator of who records, and the clicks on the notifications going to the library, over
//! a store in memory, which the test fills with the apps its build made; and an engine over them,
//! on time that stands still, with no windows and nobody to ask. The test plays the host: it
//! runs the app's tasks, and reports through Waft's client what the system does.

use crate::logic::preferences::Preferences;
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy};
use crate::state::native_code::NativeCode;
use crate::state::test_turns::{Turn, turn_until, wake_once};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use waft::ui::Dispatcher;

use tempfile::TempDir;
use waft::ui::{Platform, PlatformRef};
use waft::{Entity, Shell, Subscription};

use waft_test::TestPlatform;
use waos::{
    OpenConfiguration, OpenedFor, WaOS, WaOSHandle,
    testing::InstalledInMemory,
    testing::Setup,
    testing::engine::{self, NoWindows},
    testing::installs,
    testing::start,
};
use waos_capabilities::ProgramFolders;
use waos_dev_protocol::{OutputStream as AttachedStream, RunEnd, RunEvent};
use waos_engine::{
    AppInstance, Device, DeviceImageCodecs, DeviceVideoFrameReaders, EngineTime, ManualTime,
    OutputStream, ProgramOutput, RecordingDevice, ShellCompositor, ShellNotifications,
    ShellRecordingIndicator,
};
use waos_package::ProgramId;
use waos_program_window::WaftCompositor;

use super::cameras::Cameras;
use super::image_codecs::ImageCodecs;
use super::library::{Library, WantsToBeSeen, open_library, take_notification_clicks, work};
use super::media_assets::MediaAssets;
use super::media_players::MediaPlayers;
use super::notifications::Notifications;
use super::opener::Opener;
use super::shells::this_system;
use super::video_decoders::VideoDecoders;
use crate::logic::frame_readers::FrameReaders;
use crate::logic::package_copies::PackageCopies;

/// `path` as the engine hands it to the system: its links resolved, named as the system's apps
/// name it (`waos_engine::machine_paths::plain`).
pub(crate) fn real_path(path: &Path) -> PathBuf {
    waos_engine::machine_paths::plain(std::fs::canonicalize(path).expect("resolving a test's path"))
}

pub(crate) struct TestSystem {
    pub(crate) shell: Shell,
    /// The platform the app runs on, which tells the test when a task wakes the app.
    platform: Rc<TestPlatform>,
    /// The app's notifications as the engine reaches them, for a test to call as the engine does.
    pub(crate) notifications: Option<Arc<dyn ShellNotifications>>,
    /// WaOS, which the app was started over.
    pub(crate) waos: WaOSHandle,
    /// WaOS, which the system keeps and lets go of as it ends.
    _owner: WaOS,
    /// Where each app's own folders are.
    app_folders: PathBuf,
    /// The installed apps, which the test fills with the apps its build made.
    installed: InstalledInMemory,
    /// Where the app instances' tasks run, and an open is waited for.
    runtime: tokio::runtime::Handle,
    pub(crate) library: Entity<Library>,
    /// How many times the library asked to be seen.
    asked_to_be_seen: Rc<Cell<usize>>,
    /// What the engine's indicator of who records was told, in order.
    recording_told: Arc<ToldRecordings>,
    _seen: Subscription,
    /// The engine's time, which stands still, so no program freezes for being out of sight.
    _time: ManualTime,
    /// The test's own folder, removed with the system.
    _folder: TempDir,
}

impl TestSystem {
    /// The app over `platform`, with an engine whose shell has the app's notifications and
    /// compositor where `platform` has them, and the app's indicator of who records, and whose
    /// device has the app's opener, players, reading of media, frame readers and cameras where
    /// `platform` has them.
    pub(crate) fn new(platform: TestPlatform) -> TestSystem {
        let folder = tempfile::tempdir().unwrap();
        let copies = PackageCopies::clear(folder.path().join("package-copies")).unwrap();
        let preferences_file = folder.path().join("preferences.toml");
        let opener = Opener::of(&platform);
        let notifications = Notifications::of(&platform);
        let shell_notifications = (notifications.as_ref())
            .map(|notifications| Arc::<dyn ShellNotifications>::from(notifications.shell()));
        let media_players = MediaPlayers::of(&platform);
        let media_assets = MediaAssets::of(&platform);
        let image_codecs = ImageCodecs::of(&platform);
        let video_decoders = VideoDecoders::of(&platform);
        let cameras = Cameras::of(&platform);
        let recording_told = Arc::new(ToldRecordings::default());
        let mut shell = engine::shell(Arc::new(NoWindows));
        shell.notifications = (shell_notifications.clone())
            .map(|notifications| Box::new(notifications) as Box<dyn ShellNotifications>);
        shell.recording_indicator =
            Some(Box::new(Arc::clone(&recording_told)) as Box<dyn ShellRecordingIndicator>);
        let photo_codecs = (image_codecs.as_ref())
            .map(|codecs| Arc::<dyn DeviceImageCodecs>::from(codecs.shell()));
        let device = Device {
            opener: opener.as_ref().map(Opener::shell),
            media_players: media_players.as_ref().map(MediaPlayers::shell),
            media_assets: media_assets.as_ref().map(MediaAssets::shell),
            simulated_cameras: this_system::simulated_cameras(photo_codecs),
            image_codecs: image_codecs.as_ref().map(ImageCodecs::shell),
            gpus: video_decoders.as_ref().map(VideoDecoders::shell),
            cameras: cameras.as_ref().map(Cameras::shell),
            video_frame_readers: platform
                .video_frame_readers()
                .map(|_| Box::new(FrameReaders) as Box<dyn DeviceVideoFrameReaders>),
            ..Device::default()
        };
        shell.compositor = platform.compositor().map(|compositor| {
            Box::new(WaftCompositor::new(compositor)) as Box<dyn ShellCompositor>
        });
        let time = ManualTime::new();
        let work = work().unwrap();
        let installed = InstalledInMemory::default();
        let runtime = work.handle().clone();
        let mut setup = Setup::for_tests(folder.path(), installed.stores(), runtime.clone());
        let app_folders = setup.config.app_folders.clone();
        setup.config.time = EngineTime::Manual(time.clone());
        let owner = start(setup, device);
        owner.set_shell(shell).expect("WaOS's one shell");
        let waos = owner.handle();
        let started = Rc::new(RefCell::new(None));
        let (kept, served) = (Rc::clone(&started), waos.clone());
        let platform = Rc::new(platform);
        let shell = Shell::new(Rc::clone(&platform) as PlatformRef, move |app| {
            super::app_suspension::follow_app_suspension(app, served.clone());
            if let Some(opener) = opener {
                opener.serve(app);
            }
            let posted_as_programs =
                notifications.map(|notifications| notifications.serve(app, served.clone()));
            if let Some(video_decoders) = video_decoders {
                video_decoders.serve(app);
            }
            if let Some(media_players) = media_players {
                media_players.serve(app);
            }
            if let Some(media_assets) = media_assets {
                media_assets.serve(app);
            }
            if let Some(image_codecs) = image_codecs {
                image_codecs.serve(app);
            }
            if let Some(cameras) = cameras {
                cameras.serve(app);
            }
            let preferences = app.new_entity(|_| Preferences::open(preferences_file));
            let native_code = NativeCode::follow(app, None, false, preferences.clone());
            let library = open_library(
                app,
                served,
                copies,
                PlacementPolicy::new(Some(LaunchContainer::Window), LaunchContainer::Window),
                preferences,
                work,
                native_code,
            )
            .expect("WaOS runs");
            take_notification_clicks(app, &library, posted_as_programs);
            *kept.borrow_mut() = Some(library);
        });
        let library = started.borrow_mut().take().expect("the app started");
        let asked_to_be_seen = Rc::new(Cell::new(0));
        let counted = Rc::clone(&asked_to_be_seen);
        let seen = shell
            .app()
            .subscribe(&library, move |_, _: &WantsToBeSeen| {
                counted.set(counted.get() + 1);
            });
        TestSystem {
            shell,
            platform,
            notifications: shell_notifications,
            waos,
            _owner: owner,
            app_folders,
            installed,
            runtime,
            library,
            asked_to_be_seen,
            recording_told,
            _seen: seen,
            _time: time,
            _folder: folder,
        }
    }

    /// Installs the test program at `component` as `id`, named `name`: the store is filled with the
    /// app the test's build made (`waos::testing::installs`).
    pub(crate) fn install(&self, component: &str, id: &str, name: &str) {
        self.installed.put(installs::built_app(component, id, name));
    }

    /// Runs the test program at `component` as the app `id`, installed first where it is not, its
    /// instance opened as a developer opens it, with the store's settings for it and its own
    /// folders, what it writes to its standard output heard into `output`, as an attach hears it.
    pub(crate) fn run_as(&self, component: &str, id: &str, output: &Arc<Lines>) -> AppInstance {
        let app: ProgramId = id.parse().expect("an id");
        if self.waos.packages().unwrap().get(&app).is_none() {
            self.install(component, id, id);
        }
        let host = self.platform.dispatcher();
        run_heard(&self.waos, &self.runtime, &app, output, host)
    }

    /// The own folders of the app `id`, made where they are not yet, as its first run makes them.
    pub(crate) fn app_folders(&self, id: &ProgramId) -> ProgramFolders {
        waos::testing::app_folders(&self.app_folders, id)
    }

    /// What the library says went wrong last.
    pub(crate) fn problem(&self) -> Option<String> {
        self.library
            .read(&self.shell.app())
            .problem()
            .map(str::to_owned)
    }

    pub(crate) fn asked_to_be_seen(&self) -> usize {
        self.asked_to_be_seen.get()
    }

    /// What the app's indicator of who records was told so far, in order: which program, with
    /// what, and whether it records.
    pub(crate) fn recording_told(&self) -> Vec<(String, RecordingDevice, bool)> {
        self.recording_told.0.lock().unwrap().clone()
    }

    /// Runs the app's tasks as they wake until `done`, failing after `WITHIN`.
    pub(crate) fn run_tasks_until(&self, what: &str, done: impl Fn() -> bool) {
        turn_until(&self.platform, what, || {
            self.shell.cell().checkpoint();
            if done() { Turn::Done } else { Turn::Idle }
        });
    }

    /// Runs the app's tasks until the engine says `running` is frozen.
    pub(crate) fn run_tasks_until_frozen(&self, running: &AppInstance) {
        let frozen = wake_once(running.frozen(), self.platform.dispatcher());
        self.run_tasks_until("the app is frozen", || frozen.load(Ordering::Acquire));
    }
}

impl Drop for TestSystem {
    fn drop(&mut self) {
        self.runtime
            .block_on(waos::testing::stop_every_app(&self.waos));
    }
}

/// Opens the installed app `app` in `waos` as a developer opens it, waited for on `runtime`, what
/// it writes to its standard output heard into `output`, as an attach hears it, and `host` woken
/// as it writes and once it ends.
pub(crate) fn run_heard(
    waos: &WaOSHandle,
    runtime: &tokio::runtime::Handle,
    app: &ProgramId,
    output: &Arc<Lines>,
    host: Arc<dyn Dispatcher>,
) -> AppInstance {
    let configuration = OpenConfiguration {
        replaces_running: true,
        ..OpenConfiguration::new(OpenedFor::Development)
    };
    let opened = runtime
        .block_on(waos.apps().unwrap().open(app, configuration))
        .expect("the app opens");
    let running = opened.instance().clone();
    let attached = (waos.apps().unwrap().output(app))
        .expect("its output")
        .attach();
    output.wake(Arc::clone(&host));
    let heard = Arc::clone(output);
    runtime.spawn(async move {
        while let Some(event) = attached.next().await {
            match event {
                RunEvent::Output {
                    stream: AttachedStream::Stdout,
                    bytes,
                } => heard.write(&bytes),
                RunEvent::Ended(end) => heard.end(end),
                _ => {}
            }
        }
    });
    wake_once(running.wait(), host);
    running
}

/// What a program wrote to its standard output, line by line: as its output, or as an attach to
/// its instance hears it, with how it ended once the attach heard, after the last line.
#[derive(Default)]
pub(crate) struct Lines {
    bytes: Mutex<Vec<u8>>,
    end: Mutex<Option<RunEnd>>,
    /// The test's host, woken as the program writes, so a test turning its app looks again.
    host: OnceLock<Arc<dyn Dispatcher>>,
}

impl Lines {
    /// Wakes `host` from now on as the program writes.
    pub(crate) fn wake(&self, host: Arc<dyn Dispatcher>) {
        let _ = self.host.set(host);
    }

    /// The program wrote `bytes` to its standard output: kept, and the test's host woken.
    fn write(&self, bytes: &[u8]) {
        self.bytes.lock().unwrap().extend_from_slice(bytes);
        if let Some(host) = self.host.get() {
            host.wake_now();
        }
    }

    /// The run ended as `end`, as the attach heard after every line: kept, and the test's host
    /// woken.
    fn end(&self, end: RunEnd) {
        *self.end.lock().unwrap() = Some(end);
        if let Some(host) = self.host.get() {
            host.wake_now();
        }
    }

    /// How the run ended, once the attach heard it, which is after every line it wrote.
    pub(crate) fn ended(&self) -> Option<RunEnd> {
        self.end.lock().unwrap().clone()
    }

    pub(crate) fn has(&self, line: &str) -> bool {
        self.all().iter().any(|written| written == line)
    }

    /// Every line written so far, in order.
    pub(crate) fn all(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.bytes.lock().unwrap())
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl ProgramOutput for Lines {
    fn poll_write(
        &self,
        stream: OutputStream,
        _cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<usize> {
        if matches!(stream, OutputStream::Stdout) {
            self.write(bytes);
        }
        std::task::Poll::Ready(bytes.len())
    }
}

/// An indicator of who records that keeps what it is told, in order: which program, with what,
/// and whether it records.
#[derive(Default)]
struct ToldRecordings(Mutex<Vec<(String, RecordingDevice, bool)>>);

impl ShellRecordingIndicator for ToldRecordings {
    fn recording_changed(&self, program: &AppInstance, device: RecordingDevice, recording: bool) {
        let told = (program.name().to_owned(), device, recording);
        self.0.lock().unwrap().push(told);
    }
}
