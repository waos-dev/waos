//! The phone's files, as the main thread last read them from the system: whether WaOS may reach
//! them, which the global settings and a pick of This computer show, and This computer's home,
//! which the programs' commands start in. Read as WaOS starts and again each time it comes back to
//! the front, where the user comes back from the system's page for them (`logic::phone_files`).
//! A request for them, for something a program's user gave it, opens that page and is answered at
//! the next read: that WaOS may reach them, or, once the user was told they are still off, that it
//! may not.
//!
//! The invariant: the system is asked here alone, on the main thread; what was read is told
//! (`ReadAgain`), and a request answered, only once This computer's home is set from it, so a pick
//! answered then starts its commands in the home the user just allowed; and every request taken
//! is answered once.

use std::future::{Future, ready};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use futures::channel::oneshot;
use waft::{App, AppLifecycleListener, Context, Entity, EventEmitter};
use waos_engine::{
    AppInstance, ShellSystemPermissions, SystemPermission, SystemPermissionFuture,
    SystemPermissionState,
};
use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use super::prompts::PhoneFilesOffNotice;
use crate::logic::phone_files::{PhoneFilesAccess, SharedStorage, ThisComputerHome};
use waos_program_window::{AppEntity, serve_on_main_thread};

/// Whether WaOS may reach the phone's files, as last read.
pub(crate) struct PhoneFiles {
    access: Rc<dyn PhoneFilesAccess>,
    /// What the programs' commands start in.
    home: ThisComputerHome,
    /// Where the phone's shared storage is and whether WaOS may reach it, as last read, which the
    /// other threads read too.
    storage: SharedStorage,
    /// The requests waiting for the user to come back from the system's page.
    waiting: Vec<PhoneFilesRequest>,
    /// What tells a program's user that they are still off.
    off_notice: PhoneFilesOffNotice,
}

/// The phone's files were read again: WaOS started, or came back to the front.
pub(crate) struct ReadAgain;

impl EventEmitter<ReadAgain> for PhoneFiles {}

impl PhoneFiles {
    /// Whether WaOS may reach the phone's files, as last read.
    pub(crate) fn reachable(&self) -> bool {
        self.storage.reachable()
    }

    /// Whether the system keeps WaOS from `path`: it is on the phone's own storage, which WaOS
    /// may not reach.
    pub(crate) fn keeps_from(&self, path: &Path) -> bool {
        self.storage.keeps_from(path)
    }

    /// This computer's home, which the programs' commands start in, set at each read.
    pub(crate) fn home(&self) -> ThisComputerHome {
        self.home.clone()
    }

    /// Opens the system's page where the user lets WaOS reach the phone's files; why not, when it
    /// does not open.
    pub(crate) fn open_switch(&self) -> Result<(), String> {
        self.access.open_switch()
    }

    fn read_again(&mut self, cx: &mut Context<PhoneFiles>) {
        self.storage.set_reachable(self.access.reachable());
        self.home.set(self.access.home());
        tracing::info!(reachable = self.reachable(), home = ?self.home.get(), "the phone's files");
        cx.emit(ReadAgain);
        cx.notify();
        for request in std::mem::take(&mut self.waiting) {
            self.answer(request, cx);
        }
    }

    /// A program's user gave it something that needs the phone's files: the system's page for
    /// them opens, and the request is answered once they are read again, as the user comes back;
    /// at once where WaOS may reach them already, or the page does not open.
    fn requested(&mut self, request: PhoneFilesRequest, cx: &mut Context<PhoneFiles>) {
        if self.reachable() {
            return self.answer(request, cx);
        }
        match self.access.open_switch() {
            Ok(()) => self.waiting.push(request),
            Err(why) => {
                tracing::warn!(why, "the phone's files' page did not open");
                self.answer(request, cx);
            }
        }
    }

    /// Answers `request` as the phone's files stand: that WaOS may reach them, or, once the
    /// program's user was told they are still off, that it may not.
    fn answer(&self, request: PhoneFilesRequest, cx: &mut Context<PhoneFiles>) {
        let PhoneFilesRequest { program, reachable } = request;
        if self.reachable() {
            let _ = reachable.send(true);
            return;
        }
        let told = self.off_notice.tell(&program);
        cx.spawn(async move |_cx| {
            told.await;
            let _ = reachable.send(false);
        });
    }
}

/// One request to let WaOS reach the phone's files, for something `program`'s user gave it.
pub(crate) struct PhoneFilesRequest {
    pub(crate) program: AppInstance,
    /// Where whether WaOS may reach them goes, once the user is back from the system's page.
    pub(crate) reachable: oneshot::Sender<bool>,
}

/// The system's permission for the phone's files, as any thread reaches it: each request is
/// posted to the phone's files on the main thread, which opens the system's page for them and
/// answers once the user is back. It is the engine's system permissions on Android, whose All
/// files access guards what a user picks on the phone's storage.
#[derive(Clone)]
pub(crate) struct PhoneFilesPermission {
    phone_files: ThreadBound<AppEntity<PhoneFiles>>,
    storage: SharedStorage,
}

impl PhoneFilesPermission {
    /// Whether WaOS may reach the phone's files now.
    pub(crate) fn reachable(&self) -> bool {
        self.storage.reachable()
    }

    /// Asks the system to let WaOS reach the phone's files, for `program`, and resolves to whether
    /// it may once its user is back; as it stands where nobody answers.
    pub(crate) fn request(
        &self,
        program: &AppInstance,
    ) -> impl Future<Output = bool> + Send + use<> {
        let (reachable, answered) = oneshot::channel();
        let request = PhoneFilesRequest {
            program: program.clone(),
            reachable,
        };
        let posted = self.phone_files.post(move |phone_files| {
            phone_files.update(|phone_files, cx| phone_files.requested(request, cx));
        });
        if posted.is_err() {
            tracing::info!(
                program = program.name(),
                "WaOS is quitting: no phone's files"
            );
        }
        let storage = self.storage.clone();
        async move { answered.await.unwrap_or_else(|_| storage.reachable()) }
    }
}

impl ShellSystemPermissions for PhoneFilesPermission {
    fn state(
        &self,
        permission: SystemPermission<'_>,
        _program: &AppInstance,
    ) -> SystemPermissionState {
        match permission {
            SystemPermission::Path(path) if self.storage.keeps_from(path) => {
                SystemPermissionState::Denied
            }
            SystemPermission::Path(_) | SystemPermission::Notifications => {
                SystemPermissionState::Allowed
            }
        }
    }

    fn request(
        &self,
        permission: SystemPermission<'_>,
        program: &AppInstance,
    ) -> SystemPermissionFuture {
        if self.state(permission, program) == SystemPermissionState::Allowed {
            return Box::pin(ready(SystemPermissionState::Allowed));
        }
        let reachable = self.request(program);
        Box::pin(async move {
            if reachable.await {
                SystemPermissionState::Allowed
            } else {
                SystemPermissionState::Denied
            }
        })
    }
}

/// What the phone's files are followed with: where the other threads read them, the requests for
/// them posted to the main thread, and what tells a program's user that they are still off.
pub(crate) struct PhoneFilesFollowed {
    pub(crate) storage: SharedStorage,
    pub(crate) requests: ThreadBoundCalls<AppEntity<PhoneFiles>>,
    pub(crate) off_notice: PhoneFilesOffNotice,
}

/// What asks for the phone's files `access` reads, from any thread, and what they are followed
/// with on the main thread; a program's user is told that they are still off by `off_notice`.
pub(crate) fn phone_files_on_request(
    access: &dyn PhoneFilesAccess,
    off_notice: PhoneFilesOffNotice,
) -> (PhoneFilesPermission, PhoneFilesFollowed) {
    let storage = SharedStorage::at(access.storage());
    let (phone_files, requests) = ThreadBound::new();
    let on_request = PhoneFilesPermission {
        phone_files,
        storage: storage.clone(),
    };
    let followed = PhoneFilesFollowed {
        storage,
        requests,
        off_notice,
    };
    (on_request, followed)
}

/// The phone's files as `access` says, read now and again each time WaOS comes back to the front,
/// each request for them taken from now on.
pub(crate) fn follow_phone_files(
    app: &mut App,
    access: Rc<dyn PhoneFilesAccess>,
    followed: PhoneFilesFollowed,
) -> Entity<PhoneFiles> {
    let PhoneFilesFollowed {
        storage,
        requests,
        off_notice,
    } = followed;
    let phone_files = app.new_entity(|cx| {
        let mut phone_files = PhoneFiles {
            access,
            home: ThisComputerHome::new(PathBuf::new()),
            storage,
            waiting: Vec::new(),
            off_notice,
        };
        phone_files.read_again(cx);
        phone_files
    });
    let followed = phone_files.downgrade();
    let read_again = move |app: &mut App| {
        if let Some(phone_files) = followed.upgrade() {
            phone_files.update(app, |phone_files, cx| phone_files.read_again(cx));
        }
    };
    AppLifecycleListener::new(app).on_resume(app, Rc::new(read_again));
    serve_on_main_thread(app, requests, AppEntity::new(app, phone_files.clone()));
    phone_files
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures::FutureExt as _;
    use waft::ui::PlatformRef;
    use waft::{AppCell, AppLifecycleState};
    use waft_services::ServicesBinding;
    use waft_test::TestPlatform;
    use waos::{
        OpenConfiguration, OpenedFor, WaOS, testing::Setup, testing::installs,
        testing::start_with_no_windows,
    };
    use waos_engine::{
        AppInstance, ShellSystemPermissions, SystemPermission, SystemPermissionState,
    };

    use waft::WidgetRef;
    use waos_package::ProgramId;
    use waos_program_window::{PromptPlacement, ShownPrompt};

    use super::*;
    use crate::logic::phone_files::TestPhone;
    use crate::logic::prompts::Asking;
    use crate::state::library::work;
    use crate::state::prompts::WaosPrompts;
    use crate::state::questions::Questions;
    use crate::state::test_turns::{Turn, turn_until};

    const FOREVER: &str = "dev.example.forever";

    /// Where the test's questions go: nowhere shown, the test reading them from the questions.
    struct Unshown;

    impl PromptPlacement for Unshown {
        fn show(
            &self,
            _app: &mut App,
            _id: &ProgramId,
            _prompt: WidgetRef,
            _dismissed: Rc<dyn Fn(&mut App)>,
        ) -> ShownPrompt {
            ShownPrompt::new(|| {})
        }
    }

    /// The phone's files, out of WaOS's reach on a phone of the test's own, followed on an app
    /// of Waft's test platform, with an app running whose user picks on the phone's storage; the
    /// test plays that user, reading what they are told where it arrives.
    struct PhoneFilesTest {
        cell: Rc<AppCell>,
        platform: Rc<TestPlatform>,
        phone: Rc<TestPhone>,
        on_request: PhoneFilesPermission,
        /// What the app's user is asked, where the test reads what they are told.
        questions: Entity<Questions>,
        program: AppInstance,
        waos: WaOS,
        work: Arc<tokio::runtime::Runtime>,
        _folder: tempfile::TempDir,
    }

    impl PhoneFilesTest {
        fn new() -> PhoneFilesTest {
            let folder = tempfile::tempdir().unwrap();
            let forever = FOREVER;
            let app = installs::built_app(waos_test_programs::FOREVER, forever, "Forever");
            let work = work().unwrap();
            let setup = Setup::in_memory(folder.path(), vec![app], work.handle().clone());
            let started = start_with_no_windows(setup);
            let configuration = OpenConfiguration::new(OpenedFor::User);
            let opened = work.block_on(
                started
                    .handle()
                    .apps()
                    .unwrap()
                    .open(&forever.parse().unwrap(), configuration),
            );
            let program = opened.expect("it opens").instance().clone();
            let phone = Rc::new(TestPhone::reachable(false));
            let (prompts, prompted) = WaosPrompts::new();
            let (on_request, followed) =
                phone_files_on_request(phone.as_ref(), prompts.phone_files_off());
            let platform = Rc::new(TestPlatform::new());
            let cell = AppCell::with_platform(Rc::clone(&platform) as PlatformRef);
            let access = Rc::clone(&phone) as Rc<dyn PhoneFilesAccess>;
            follow_phone_files(&mut cell.borrow_mut(), access, followed);
            let questions = Questions::listen(
                &mut cell.borrow_mut(),
                prompted.questions,
                Some(Rc::new(Unshown)),
                started.handle(),
            );
            cell.checkpoint();
            PhoneFilesTest {
                cell,
                platform,
                phone,
                on_request,
                questions,
                program,
                waos: started,
                work,
                _folder: folder,
            }
        }

        /// The user picks a file on the phone's storage, which the system keeps from WaOS.
        fn pick_on_the_storage(&self) -> waos_engine::SystemPermissionFuture {
            let music = SystemPermission::Path(Path::new("/storage/emulated/0/Music"));
            ShellSystemPermissions::request(&self.on_request, music, &self.program)
        }

        /// Runs the app's tasks as they wake until `done`.
        fn turn_until(&self, what: &str, done: impl Fn() -> bool) {
            turn_until(&self.platform, what, || {
                self.cell.checkpoint();
                if done() { Turn::Done } else { Turn::Idle }
            });
        }

        /// Whether the app's user is told now that the phone's files are still off.
        fn told_they_are_off(&self) -> bool {
            let app = self.cell.borrow();
            let asked = self
                .questions
                .read(&app)
                .asked_of(&FOREVER.parse().unwrap());
            asked.is_some_and(|asked| matches!(asked.asking, Asking::PhoneFilesOff { .. }))
        }

        /// The user leaves WaOS for the system's page and comes back.
        fn come_back(&self) {
            for state in [AppLifecycleState::Paused, AppLifecycleState::Resumed] {
                let mut app = self.cell.borrow_mut();
                ServicesBinding::instance(&mut app).handle_lifecycle_message(&mut app, state);
            }
            self.cell.checkpoint();
        }
    }

    impl Drop for PhoneFilesTest {
        fn drop(&mut self) {
            self.work
                .block_on(waos::testing::stop_every_app(&self.waos.handle()));
        }
    }

    #[test]
    fn a_pick_out_of_reach_opens_the_systems_page_and_is_answered_as_the_user_comes_back() {
        let test = PhoneFilesTest::new();
        let mut picked = test.pick_on_the_storage();
        test.turn_until("the system's page opened", || {
            test.phone.pages_opened() == 1
        });
        assert_eq!(
            picked.as_mut().now_or_never(),
            None,
            "not while the page is open"
        );

        test.phone.reachable.set(true);
        test.come_back();

        assert_eq!(
            picked.as_mut().now_or_never(),
            Some(SystemPermissionState::Allowed)
        );
        assert!(!test.told_they_are_off(), "nothing to tell");
    }

    #[test]
    fn a_pick_still_out_of_reach_as_the_user_comes_back_is_denied_once_they_are_told() {
        let test = PhoneFilesTest::new();
        let mut picked = test.pick_on_the_storage();
        test.turn_until("the system's page opened", || {
            test.phone.pages_opened() == 1
        });

        test.come_back();

        test.turn_until("told they are off", || test.told_they_are_off());
        assert_eq!(
            picked.as_mut().now_or_never(),
            None,
            "not before it is read"
        );
        let forever: ProgramId = FOREVER.parse().unwrap();
        (test.questions).update(&mut test.cell.borrow_mut(), |questions, cx| {
            questions.reply(&forever, None, cx);
        });
        let mut state = None;
        turn_until(&test.platform, "the pick answered", || {
            test.cell.checkpoint();
            state = picked.as_mut().now_or_never();
            if state.is_some() {
                Turn::Done
            } else {
                Turn::Idle
            }
        });
        assert_eq!(state, Some(SystemPermissionState::Denied));
        assert!(!test.told_they_are_off(), "told once");
    }
}
