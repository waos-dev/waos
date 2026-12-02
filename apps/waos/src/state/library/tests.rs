//! The library over a test's WaOS kept in memory, with packages written to the test's folder and
//! sources served by an HTTP server on this machine: a package opened with WaOS is installed once
//! the user says yes and not after no, one at a time, the system's request at launch waiting for
//! WaOS to take it, and a program removed once they say yes; a source's offer is read again after
//! an install from it, update all updates every app listed newer, and a source's logo is its icon
//! or its site's picture; files opened with an installed program as WaOS starts open it and reach
//! it, while files opened with one not installed, a launch of one, and one that cannot be loaded
//! are the library's problem. A package handed without a path, through a handle or a stream of
//! the test's own, is copied and asked about, its copy removed once answered; one that cannot be
//! read or is no package is the library's problem. A development install another part of WaOS
//! makes shows, named as one. On Android, the programs' shortcuts follow what is installed.

use std::rc::Rc;
use std::sync::Mutex;

use tempfile::TempDir;
use waft::ui::PlatformRef;
use waft::{AppCell, Entity, Subscription};
use waft_test::TestPlatform;
use waos::packages::AppInMemory;
use waos::{
    EngineCompiler, WaOS, WaOSHandle,
    testing::Setup,
    testing::installs,
    testing::packages::{write_package, write_package_of},
    testing::start_with_no_windows,
};
use waos_package::{Manifest, ProgramKind, SigningKey};

use super::test_server::Server;
use super::*;
use crate::logic::package_copies::PackageCopies;
use crate::logic::program_shortcuts::{
    KeptShortcut, ProgramShortcut, ShortcutOpens, SystemShortcuts,
};
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy};
use crate::state::native_code::{NativeCode, RUNS_INTERPRETED};
use crate::state::test_turns::{Turn, turn_until};
use crate::ui::certificate_dialog;
use waos_headless::testing::poll_until;

const TRIANGLE: &str = "dev.example.triangle";
const SURVEY: &str = "dev.example.survey";

/// The library, on an app of an inert platform whose tasks the test runs, over a store and an
/// engine in a folder of the test's own.
struct TestLibrary {
    cell: Rc<AppCell>,
    /// The platform the app runs on, which tells the test when a task wakes the app.
    platform: Rc<TestPlatform>,
    library: Entity<Library>,
    waos: WaOSHandle,
    /// WaOS, which the test keeps and lets go of as it ends.
    _owner: WaOS,
    folder: TempDir,
    key: SigningKey,
    /// How many times the library asked to be seen.
    asked_to_be_seen: Rc<Mutex<usize>>,
    _seen: Subscription,
    native_code: Entity<NativeCode>,
}

impl TestLibrary {
    /// The library with nothing installed.
    fn new() -> TestLibrary {
        TestLibrary::with(|_| Vec::new())
    }

    /// The library with the apps `apps` makes in the test's folder installed.
    fn with(apps: impl FnOnce(&std::path::Path) -> Vec<AppInMemory>) -> TestLibrary {
        TestLibrary::opening(Some(LaunchContainer::Window), false, apps, |_| {})
    }

    /// The library with the apps `apps` makes installed, as an install that interprets apps'
    /// code has it, as one from the App Store does.
    fn interpreting(apps: impl FnOnce(&std::path::Path) -> Vec<AppInMemory>) -> TestLibrary {
        TestLibrary::opening(Some(LaunchContainer::Tab), true, apps, |_| {})
    }

    /// The library with the apps `apps` makes installed, their code compiled into signed
    /// libraries, as on an iPhone, with no certificate to sign one with.
    fn signing_without_certificate(
        apps: impl FnOnce(&std::path::Path) -> Vec<AppInMemory>,
    ) -> TestLibrary {
        TestLibrary::opening(Some(LaunchContainer::Window), false, apps, |setup| {
            let compiler = installs::compiler_without_certificate();
            setup.config.compiler = compiler.clone();
            setup.config.install_compiler = Arc::new(EngineCompiler(compiler));
        })
    }

    /// The library, opening apps in `system_container`, or where the user chooses where it is
    /// none, interpreting apps' code where `interprets` says, with WaOS's preferences kept in the
    /// test's folder and the apps `apps` makes there installed, WaOS's setup as `set_up` leaves
    /// it.
    fn opening(
        system_container: Option<LaunchContainer>,
        interprets: bool,
        apps: impl FnOnce(&std::path::Path) -> Vec<AppInMemory>,
        set_up: impl FnOnce(&mut Setup),
    ) -> TestLibrary {
        let folder = tempfile::tempdir().unwrap();
        let preferences_file = folder.path().join("preferences.toml");
        let apps = apps(folder.path());
        let copies = PackageCopies::clear(folder.path().join("package-copies")).unwrap();
        let work = work().unwrap();
        let mut setup = Setup::in_memory(folder.path(), apps, work.handle().clone());
        set_up(&mut setup);
        let owner = start_with_no_windows(setup);
        let started = owner.handle();
        let platform = Rc::new(TestPlatform::new());
        let cell = AppCell::with_platform(Rc::clone(&platform) as PlatformRef);
        let preferences = (cell.borrow_mut()).new_entity(|_| Preferences::open(preferences_file));
        let policy = PlacementPolicy::new(system_container, LaunchContainer::Window);
        let native_code = NativeCode::follow(
            &mut cell.borrow_mut(),
            None,
            interprets,
            preferences.clone(),
        );
        let library = open_library(
            &mut cell.borrow_mut(),
            started.clone(),
            copies,
            policy,
            preferences,
            work,
            native_code.clone(),
        )
        .expect("WaOS runs");
        let asked_to_be_seen = Rc::new(Mutex::new(0));
        let counted = Rc::clone(&asked_to_be_seen);
        let seen = cell
            .borrow_mut()
            .subscribe(&library, move |_, _: &WantsToBeSeen| {
                *counted.lock().unwrap() += 1;
            });
        cell.checkpoint();
        TestLibrary {
            cell,
            platform,
            library,
            waos: started,
            _owner: owner,
            folder,
            key: SigningKey::generate(),
            asked_to_be_seen,
            _seen: seen,
            native_code,
        }
    }

    /// A package of `id` at `version`, made of `component`, signed with the test's key and
    /// written to the test's folder.
    fn package(&self, id: &str, version: &str, component: &[u8]) -> PathBuf {
        let packages = self.folder.path().join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        write_package(&packages, id, "Triangle", version, component, &self.key)
    }

    /// `component` packaged as the tool `id`, at `version`.
    fn tool_package(&self, id: &str, version: &str, component: &[u8]) -> PathBuf {
        let packages = self.folder.path().join("packages");
        std::fs::create_dir_all(&packages).unwrap();
        let manifest = Manifest::new(id.parse().unwrap(), "Grep", version.parse().unwrap())
            .unwrap()
            .with_kind(ProgramKind::Tool);
        write_package_of(&packages, &manifest, component, &self.key)
    }

    fn update(&self, f: impl FnOnce(&mut Library, &mut Context<Library>)) {
        self.library.update(&mut self.cell.borrow_mut(), f);
        self.cell.checkpoint();
    }

    fn read<R>(&self, f: impl FnOnce(&Library) -> R) -> R {
        f(self.library.read(&self.cell.borrow()))
    }

    /// Runs the app's tasks as they wake until `done`, failing after the tests' deadline.
    fn wait_until(&self, what: &str, done: impl Fn(&Library) -> bool) {
        turn_until(&self.platform, what, || {
            self.cell.checkpoint();
            if self.read(&done) {
                Turn::Done
            } else {
                Turn::Idle
            }
        });
    }

    /// The ids and versions installed, by id.
    fn installed(&self) -> Vec<(String, String)> {
        self.read(|library| {
            library
                .installed()
                .iter()
                .map(|program| {
                    (
                        program.manifest.id().to_string(),
                        program.manifest.version().to_string(),
                    )
                })
                .collect()
        })
    }

    /// What the one source added offers for each program it lists, once it has been read.
    fn offers(&self) -> Vec<(String, Offer)> {
        self.read(|library| match &library.sources()[0].listing {
            Listing::Read(offers) => offers
                .iter()
                .map(|(program, offer)| (program.id.to_string(), offer.clone()))
                .collect(),
            _ => Vec::new(),
        })
    }

    /// Opens `package` with WaOS and says yes to its install, which the package manager does,
    /// compiling it; returns once it is installed, or is the library's problem.
    fn installs_after_yes(&self, package: PathBuf) {
        self.update(|library, cx| library.open_files(vec![package], cx));
        self.update(|library, cx| library.answer(true, cx));
        self.wait_until("the install", |library| library.is_idle());
    }

    /// Says yes to what the library asks now, and returns once the package manager is done.
    fn answers_yes(&self) {
        self.update(|library, cx| library.answer(true, cx));
        self.wait_until("the answer's work", |library| library.is_idle());
    }

    fn asked_to_be_seen(&self) -> usize {
        *self.asked_to_be_seen.lock().unwrap()
    }
}

/// What the library asks now, in words a test compares.
fn question(library: &Library) -> Option<String> {
    library.question().map(|question| match question {
        Question::Install(package) => format!("install {}", package.manifest().id()),
        Question::Remove { id, name } => format!("remove {id} ({name})"),
        Question::RunInterpreted { id, name } => format!("run {id} ({name}) interpreted"),
    })
}

#[test]
fn a_package_opened_with_waos_is_installed_once_the_user_says_yes_and_not_after_no() {
    let library = TestLibrary::new();
    let package = library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT);
    library.update(|library, cx| library.open_files(vec![package.clone()], cx));
    assert_eq!(
        library.read(question).as_deref(),
        Some("install dev.example.triangle")
    );
    library.update(|library, cx| library.answer(false, cx));
    assert!(library.installed().is_empty(), "not after no");
    assert_eq!(library.read(question), None);

    library.update(|library, cx| library.open_files(vec![package], cx));
    assert_eq!(library.asked_to_be_seen(), 2, "each time it asks");
    assert!(library.installed().is_empty(), "not before the answer");
    library.answers_yes();
    assert_eq!(
        library.installed(),
        [(TRIANGLE.to_owned(), "1.0.0".to_owned())]
    );
    assert_eq!(library.read(question), None);
    assert_eq!(
        library.read(|library| library.problem().map(str::to_owned)),
        None
    );
}

#[test]
fn a_development_install_made_elsewhere_shows_named_as_one() {
    let test = TestLibrary::new();
    let manifest = Manifest::new(
        TRIANGLE.parse().unwrap(),
        "Triangle",
        "0.1.0".parse().unwrap(),
    )
    .unwrap();
    installs::install_development(&test.waos, manifest, waos_test_programs::FOREVER);
    test.wait_until("the development install shows", |library| {
        !library.installed().is_empty()
    });
    let names: Vec<String> = test.read(|library| {
        library
            .installed()
            .iter()
            .map(InstalledProgram::name)
            .collect()
    });
    assert_eq!(names, ["Triangle (Development)"]);
    assert_eq!(
        test.installed(),
        [(
            "dev.example.triangle.development".to_owned(),
            "0.1.0".to_owned()
        )]
    );
}

#[test]
fn packages_the_system_opens_with_waos_at_launch_and_later_are_asked_about() {
    let library = TestLibrary::new();
    let triangle = library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT);
    let survey = library.package(SURVEY, "2.0.0", waos::testing::installs::EMPTY_COMPONENT);
    let opened = |package: PathBuf| waft::ui::OpenRequest {
        files: vec![waft::ui::PickedFile::Path(package)],
        links: vec!["https://example.com/".to_owned()],
    };
    library.cell.borrow_mut().open_requested(opened(triangle));
    take_files_opened_with_waos(
        &mut library.cell.borrow_mut(),
        &library.library,
        &library.native_code,
        None,
    );
    library.cell.checkpoint();
    assert_eq!(
        library.read(question).as_deref(),
        Some("install dev.example.triangle"),
        "the launch's request waited for WaOS"
    );
    library.cell.borrow_mut().open_requested(opened(survey));
    library.cell.checkpoint();
    library.update(|library, cx| library.answer(false, cx));
    assert_eq!(
        library.read(question).as_deref(),
        Some("install dev.example.survey")
    );
    assert_eq!(library.asked_to_be_seen(), 2);
}

#[test]
fn packages_opened_together_are_asked_about_one_at_a_time() {
    let library = TestLibrary::new();
    let triangle = library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT);
    let survey = library.package(SURVEY, "2.0.0", waos::testing::installs::EMPTY_COMPONENT);
    library.update(|library, cx| library.open_files(vec![triangle, survey], cx));
    assert_eq!(
        library.read(question).as_deref(),
        Some("install dev.example.triangle")
    );
    library.update(|library, cx| library.answer(false, cx));
    assert_eq!(
        library.read(question).as_deref(),
        Some("install dev.example.survey")
    );
    library.answers_yes();
    assert_eq!(
        library.installed(),
        [(SURVEY.to_owned(), "2.0.0".to_owned())]
    );
}

#[test]
fn a_file_that_cannot_be_installed_is_the_librarys_problem() {
    let library = TestLibrary::new();
    let notes = library.folder.path().join("notes.txt");
    std::fs::write(&notes, "hello").unwrap();
    library.update(|library, cx| library.open_files(vec![notes], cx));
    let problem = library.read(|library| library.problem().map(str::to_owned));
    assert!(problem.is_some_and(|problem| problem.contains(".wapk")));
    assert_eq!(library.read(question), None);
    assert_eq!(library.asked_to_be_seen(), 1, "to say why");
    library.update(|library, cx| library.dismiss_problem(cx));
    assert_eq!(
        library.read(|library| library.problem().map(str::to_owned)),
        None
    );
}

#[test]
fn a_program_is_removed_once_the_user_says_yes() {
    let library = TestLibrary::new();
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    library.update(|library, cx| library.ask_to_remove(&triangle, cx));
    assert_eq!(
        library.read(question).as_deref(),
        Some("remove dev.example.triangle (Triangle)")
    );
    library.update(|library, cx| library.answer(false, cx));
    assert_eq!(library.installed().len(), 1, "kept after no");
    library.update(|library, cx| library.ask_to_remove(&triangle, cx));
    library.answers_yes();
    assert!(library.installed().is_empty());
}

#[test]
fn a_sources_offer_is_read_again_after_an_install_from_it() {
    let library = TestLibrary::new();
    let server = Server::start();
    let package = library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT);
    server.publish(TRIANGLE, &package, "1.0.0");
    library.update(|library, cx| library.add_source(&server.source(), cx));
    library.wait_until("the source's listing", |library| {
        matches!(library.sources()[0].listing, Listing::Read(_))
    });
    assert_eq!(library.offers(), [(TRIANGLE.to_owned(), Offer::Install)]);

    install_what_the_source_lists(&library);

    assert_eq!(library.offers(), [(TRIANGLE.to_owned(), Offer::Installed)]);
}

#[test]
fn update_all_updates_every_app_listed_newer() {
    let library = TestLibrary::new();
    let (empty, server) = (waos::testing::installs::EMPTY_COMPONENT, Server::start());
    for id in [TRIANGLE, SURVEY] {
        installs::install_package(&library.waos, &library.package(id, "1.0.0", empty));
    }
    let newer = [TRIANGLE, SURVEY].map(|id| (id, library.package(id, "1.1.0", empty)));
    server.publish_each(
        &newer
            .each_ref()
            .map(|(id, package)| (*id, package.as_path(), "1.1.0")),
    );
    library.update(|library, cx| library.add_source(&server.source(), cx));
    library.wait_until("the newer listing", |library| {
        let catalog = library.catalog();
        catalog.len() == 2 && (catalog.iter()).all(|app| matches!(app.offer, Offer::Update { .. }))
    });

    library.update(|library, cx| library.update_all(cx));

    library.wait_until("the updates", |library| {
        (library.catalog().iter()).all(|app| app.offer == Offer::Installed)
    });
    assert_eq!(
        library.installed(),
        [
            (SURVEY.to_owned(), "1.1.0".to_owned()),
            (TRIANGLE.to_owned(), "1.1.0".to_owned())
        ]
    );
}

/// A source's logo is the icon it lists; one that lists none shows the picture of the site it
/// is on.
#[test]
fn a_sources_logo_is_the_icon_it_lists_or_its_sites_picture() {
    let source: Source = "apps.example/waos".parse().unwrap();
    let listing = |icon: Option<&str>| SourceListing {
        source: source.clone(),
        listing: Listing::Reading,
        name: None,
        icon: icon.map(str::to_owned),
        featured: Vec::new(),
    };
    assert_eq!(listing(Some("logo.png")).logo(), "logo.png");
    assert_eq!(listing(None).logo(), source.site_picture());
}

/// Installs the first program the one source lists, and waits until it is installed.
fn install_what_the_source_lists(library: &TestLibrary) {
    let (source, listed) = library.read(|library| {
        let read = &library.sources()[0];
        let Listing::Read(offers) = &read.listing else {
            panic!("the source is read");
        };
        (read.source.clone(), offers[0].0.clone())
    });
    library.update(|library, cx| library.install_from(&source, &listed, cx));
    assert!(library.read(|library| library.operation(&listed.id).is_some()));
    library.wait_until("the install", |library| {
        library.operation(&listed.id).is_none()
    });
    assert_eq!(
        library.read(|library| library.problem().map(str::to_owned)),
        None
    );
}

#[test]
fn text_that_names_no_source_is_the_librarys_problem() {
    let library = TestLibrary::new();
    library.update(|library, cx| library.add_source("a triangle, please", cx));
    assert!(library.read(|library| library.problem().is_some()));
    assert!(library.read(|library| library.sources().is_empty()));
}

#[test]
fn waos_comes_with_the_official_source() {
    assert_eq!(
        first_sources()
            .iter()
            .map(Source::to_string)
            .collect::<Vec<_>>(),
        ["list.waos.app"]
    );
}

#[test]
fn a_removed_source_takes_its_listing_with_it() {
    let library = TestLibrary::new();
    let server = Server::start();
    server.publish(
        TRIANGLE,
        &library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT),
        "1.0.0",
    );
    let index = server.source();
    library.update(|library, cx| library.add_source(&index, cx));
    let source = library.read(|library| library.sources()[0].source.clone());
    library.update(|library, cx| library.remove_source(&source, cx));
    assert!(library.read(|library| library.sources().is_empty()));
    library.wait_until("the listing read", |library| library.is_idle());
    assert!(
        library.read(|library| library.sources().is_empty()),
        "a listing read after the source went is dropped"
    );
}

#[test]
fn a_launch_for_a_program_no_longer_installed_says_so() {
    let library = TestLibrary::new();
    let gone: ProgramId = "dev.example.gone".parse().unwrap();
    library.update(|library, cx| library.open_for_launch(&gone, None, cx));
    assert_eq!(
        library.read(|library| library.problem().map(str::to_owned)),
        Some("dev.example.gone is not installed, or its files cannot be read".to_owned())
    );
    assert_eq!(library.asked_to_be_seen(), 1);
}

#[test]
fn files_opened_with_an_installed_program_at_start_open_it_and_reach_it() {
    let library = TestLibrary::with(|_| {
        let opener = installs::built_app(waos_test_programs::OPENER, TRIANGLE, "Opener");
        vec![opener]
    });
    let notes = std::fs::canonicalize(library.folder.path())
        .unwrap()
        .join("notes.md");
    std::fs::write(&notes, "my notes").unwrap();
    let request = OpenRequest {
        files: vec![notes.clone()],
        links: Vec::new(),
    };
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    library.update(|library, cx| library.open_with(&triangle, request, cx));
    wait_for_runs(&library, &[TRIANGLE]);
    poll_until("the program writes to the file", || {
        std::fs::read_to_string(&notes).unwrap() == "my notes, seen"
    });
    futures::executor::block_on(waos::testing::stop_every_app(&library.waos));
    wait_for_runs(&library, &[]);
}

#[test]
fn files_opened_with_a_program_not_installed_are_the_librarys_problem() {
    let library = TestLibrary::new();
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    let request = OpenRequest {
        files: vec![library.folder.path().join("notes.md")],
        links: Vec::new(),
    };
    library.update(|library, cx| library.open_with(&triangle, request, cx));
    library.wait_until("the open's answer", |library| library.problem().is_some());
    let problem = library
        .read(|library| library.problem().map(str::to_owned))
        .unwrap();
    assert!(problem.contains("is not installed"), "{problem}");
    assert_eq!(library.asked_to_be_seen(), 1, "to say why");
}

#[test]
fn a_program_that_cannot_be_loaded_is_the_librarys_problem() {
    let library =
        TestLibrary::with(|folder| vec![installs::spoiled_app(TRIANGLE, "Triangle", folder)]);
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    library.update(|library, cx| library.open(&triangle, cx));
    library.wait_until("the open's answer", |library| library.problem().is_some());
    let problem = library
        .read(|library| library.problem().map(str::to_owned))
        .unwrap();
    assert!(problem.contains("could not be opened"), "{problem}");
    assert_eq!(library.asked_to_be_seen(), 1, "to say why");
    assert!(waos::testing::apps_running(&library.waos).is_empty());
}

/// Waits until the runs are exactly `names`, as the library hears of them.
fn wait_for_runs(library: &TestLibrary, names: &[&str]) {
    turn_until(&library.platform, &format!("the runs {names:?}"), || {
        library.cell.checkpoint();
        let mut running = waos::testing::apps_running(&library.waos);
        running.sort();
        if running == names {
            Turn::Done
        } else {
            Turn::Idle
        }
    });
}

/// A document handed without a path that seeks, as Android hands one from its Files app: `bytes`
/// under `name`, or an error at every read.
struct TestHandle {
    name: String,
    bytes: Option<Vec<u8>>,
}

impl ui::FileHandle for TestHandle {
    fn name(&self) -> &str {
        &self.name
    }

    fn url(&self) -> String {
        format!("content://test/{}", self.name)
    }

    fn size(&self) -> ui::FileSizeFuture {
        let size = self.bytes.as_ref().map(|bytes| bytes.len() as u64);
        Box::pin(async move { size.ok_or_else(|| std::io::Error::other("the provider is gone")) })
    }

    fn read_at<'a>(&'a self, offset: u64, buf: &'a mut [u8]) -> ui::FileReadFuture<'a> {
        Box::pin(async move {
            let bytes = self
                .bytes
                .as_ref()
                .ok_or_else(|| std::io::Error::other("the provider is gone"))?;
            let rest = &bytes[(offset as usize).min(bytes.len())..];
            let read = rest.len().min(buf.len());
            buf[..read].copy_from_slice(&rest[..read]);
            Ok(read)
        })
    }

    fn open_write(&self) -> Option<ui::FileOpenFuture<Box<dyn ui::FileWriter>>> {
        None
    }
}

/// A document handed without a path that is a pipe, read once through: `bytes` under `name`.
struct TestStream {
    name: String,
    bytes: std::io::Cursor<Vec<u8>>,
}

impl ui::FileStream for TestStream {
    fn name(&self) -> &str {
        &self.name
    }

    fn url(&self) -> String {
        format!("content://test/{}", self.name)
    }

    fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> ui::FileReadFuture<'a> {
        Box::pin(async move { std::io::Read::read(&mut self.bytes, buf) })
    }
}

impl TestLibrary {
    /// What is in the folder the packages handed without a path are copied to.
    fn copies(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.folder.path().join("package-copies"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    /// Hands the library `document`, as the system opens a document with WaOS.
    fn open_document(&self, document: PickedFile) {
        self.update(|library, cx| library.open_documents(vec![document], cx));
    }

    /// A handle to `file`'s bytes under `name`.
    fn handle(name: &str, file: &std::path::Path) -> PickedFile {
        PickedFile::Handle(Box::new(TestHandle {
            name: name.to_owned(),
            bytes: Some(std::fs::read(file).unwrap()),
        }))
    }
}

#[test]
fn a_package_handed_as_a_handle_is_copied_asked_about_and_its_copy_removed_once_installed() {
    let library = TestLibrary::new();
    let package = library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT);
    library.open_document(TestLibrary::handle("triangle.wapk", &package));
    library.wait_until("the question", |library| library.question().is_some());
    assert_eq!(library.copies().len(), 1, "a copy while it is asked about");
    library.answers_yes();
    assert_eq!(
        library.installed(),
        [(TRIANGLE.to_owned(), "1.0.0".to_owned())]
    );
    assert!(library.copies().is_empty(), "the copy goes once answered");
}

#[test]
fn a_package_handed_as_a_stream_is_asked_about_and_its_copy_removed_once_refused() {
    let library = TestLibrary::new();
    let package = library.package(TRIANGLE, "1.0.0", waos::testing::installs::EMPTY_COMPONENT);
    library.open_document(PickedFile::Stream(Box::new(TestStream {
        name: "triangle.wapk".to_owned(),
        bytes: std::io::Cursor::new(std::fs::read(&package).unwrap()),
    })));
    library.wait_until("the question", |library| library.question().is_some());
    library.update(|library, cx| library.answer(false, cx));
    assert!(library.installed().is_empty());
    assert!(library.copies().is_empty(), "the copy goes once answered");
}

#[test]
fn a_document_that_cannot_be_read_is_the_librarys_problem() {
    let library = TestLibrary::new();
    library.open_document(PickedFile::Handle(Box::new(TestHandle {
        name: "triangle.wapk".to_owned(),
        bytes: None,
    })));
    library.wait_until("the problem", |library| library.problem().is_some());
    let problem = library.read(|library| library.problem().unwrap().to_owned());
    assert!(
        problem.contains("triangle.wapk could not be read"),
        "{problem}"
    );
    assert!(
        *library.asked_to_be_seen.lock().unwrap() > 0,
        "it asks to be seen"
    );
    assert!(library.copies().is_empty());
}

#[test]
fn a_document_that_is_no_package_is_the_problem_and_its_copy_goes() {
    let library = TestLibrary::new();
    let not_a_package = library.folder.path().join("notes.txt");
    std::fs::write(&not_a_package, b"hello").unwrap();
    library.open_document(TestLibrary::handle("notes.wapk", &not_a_package));
    library.wait_until("the problem", |library| library.problem().is_some());
    assert!(library.read(|library| library.question().is_none()));
    assert!(library.copies().is_empty());
}

#[test]
fn files_handed_to_waos_are_told_apart_into_paths_and_documents() {
    let files = vec![
        PickedFile::Path(PathBuf::from("/tmp/a.wapk")),
        PickedFile::Stream(Box::new(TestStream {
            name: "b.wapk".to_owned(),
            bytes: std::io::Cursor::new(Vec::new()),
        })),
    ];
    let opened = OpenedFiles::of(files);
    assert_eq!(opened.paths, [PathBuf::from("/tmp/a.wapk")]);
    assert_eq!(opened.documents.len(), 1);
}

/// What the library asked of a system's shortcuts, as a phone's launcher would keep them: each
/// shortcut by its id, pinned or recent, enabled or not.
#[derive(Default)]
struct TestShortcuts {
    pins: bool,
    kept: std::cell::RefCell<Vec<KeptShortcut>>,
    /// The ids the launcher was asked to pin, in order.
    pin_requests: std::cell::RefCell<Vec<String>>,
    /// The ids put first among the recent programs, in order, which the launcher keeps unpinned.
    recent: std::cell::RefCell<Vec<String>>,
    /// Each shortcut updated, in order.
    updates: std::cell::RefCell<Vec<ProgramShortcut>>,
}

impl TestShortcuts {
    /// Keeps the shortcut `id`, pinned where `pinned`, which a pin makes so for one kept already.
    fn keep(&self, id: &str, pinned: bool) {
        let mut kept = self.kept.borrow_mut();
        match kept.iter_mut().find(|shortcut| shortcut.id == id) {
            Some(shortcut) => shortcut.pinned |= pinned,
            None => kept.push(KeptShortcut {
                id: id.to_owned(),
                pinned,
                enabled: true,
                disabled_by_waos: false,
            }),
        }
    }

    /// Whether the shortcut `id` is kept, and enabled.
    fn state_of(&self, id: &str) -> Option<bool> {
        let kept = self.kept.borrow();
        kept.iter()
            .find(|shortcut| shortcut.id == id)
            .map(|shortcut| shortcut.enabled)
    }
}

impl SystemShortcuts for TestShortcuts {
    fn pins(&self) -> bool {
        self.pins
    }

    fn icon_size(&self) -> u32 {
        8
    }

    fn request_pin(
        &self,
        shortcut: &ProgramShortcut,
    ) -> futures::future::LocalBoxFuture<'static, Result<(), String>> {
        self.pin_requests.borrow_mut().push(shortcut.id.to_string());
        self.keep(shortcut.id.as_str(), true);
        Box::pin(std::future::ready(Ok(())))
    }

    fn add_recent(&self, shortcut: &ProgramShortcut) {
        self.recent.borrow_mut().push(shortcut.id.to_string());
        self.keep(shortcut.id.as_str(), false);
    }

    fn kept(&self) -> futures::future::LocalBoxFuture<'static, Result<Vec<KeptShortcut>, String>> {
        Box::pin(std::future::ready(Ok(self.kept.borrow().clone())))
    }

    fn update(
        &self,
        shortcuts: &[ProgramShortcut],
    ) -> futures::future::LocalBoxFuture<'static, Result<(), String>> {
        self.updates.borrow_mut().extend_from_slice(shortcuts);
        Box::pin(std::future::ready(Ok(())))
    }

    fn enable(&self, ids: &[ProgramId]) {
        for shortcut in self.kept.borrow_mut().iter_mut() {
            if ids.iter().any(|id| id.as_str() == shortcut.id) {
                shortcut.enabled = true;
                shortcut.disabled_by_waos = false;
            }
        }
    }

    fn disable(&self, ids: &[String]) {
        for shortcut in self.kept.borrow_mut().iter_mut() {
            if ids.contains(&shortcut.id) {
                shortcut.enabled = false;
                shortcut.disabled_by_waos = true;
            }
        }
    }

    fn hear_taps(&self, _tapped: Box<dyn Fn(ProgramId)>) {}
}

impl TestLibrary {
    /// Keeps the programs' shortcuts in a system of the test's own, whose launcher pins as `pins`
    /// says, already keeping shortcuts of `kept`.
    fn keeping_shortcuts(&self, pins: bool, kept: &[&str]) -> Rc<TestShortcuts> {
        let system = Rc::new(TestShortcuts {
            pins,
            ..TestShortcuts::default()
        });
        for id in kept {
            system.keep(id, true);
        }
        let kept_in = Rc::clone(&system) as Rc<dyn SystemShortcuts>;
        self.update(|library, cx| library.keep_shortcuts(kept_in, cx));
        system
    }
}

#[test]
fn a_program_installed_for_the_first_time_is_offered_the_home_screen_and_an_update_is_not() {
    let library = TestLibrary::new();
    let shortcuts = library.keeping_shortcuts(true, &[]);
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    library.wait_until("the pin's request", |_| {
        !shortcuts.pin_requests.borrow().is_empty()
    });
    library.installs_after_yes(library.package(
        TRIANGLE,
        "2.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    library.wait_until("the update's shortcut updated", |_| {
        !shortcuts.updates.borrow().is_empty()
    });
    assert_eq!(*shortcuts.pin_requests.borrow(), [TRIANGLE]);
    let updated = shortcuts.updates.borrow().last().cloned().unwrap();
    assert_eq!(updated.name, "Triangle");
    assert_eq!(updated.opens, ShortcutOpens::OwnTask);
}

#[test]
fn the_home_screen_is_offered_only_where_the_launcher_pins() {
    let library = TestLibrary::new();
    let shortcuts = library.keeping_shortcuts(false, &[]);
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    assert!(!library.read(|library| library.adds_to_home_screen(&triangle)));
    library.wait_until("the install's work", |library| library.is_idle());
    assert!(shortcuts.pin_requests.borrow().is_empty());
}

#[test]
fn a_program_opened_goes_first_among_the_recent_programs() {
    let library = TestLibrary::new();
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    let shortcuts = library.keeping_shortcuts(true, &[]);
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    library.update(|library, cx| library.open(&triangle, cx));
    library.wait_until("the recent program", |_| {
        !shortcuts.recent.borrow().is_empty()
    });
    assert_eq!(*shortcuts.recent.borrow(), [TRIANGLE]);
}

#[test]
fn a_tool_is_offered_no_place_on_the_home_screen_and_a_shortcut_it_had_is_disabled() {
    let library = TestLibrary::new();
    let shortcuts = library.keeping_shortcuts(true, &[TRIANGLE]);
    library.installs_after_yes(library.tool_package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    library.wait_until("the tool's shortcut disabled", |_| {
        shortcuts.state_of(TRIANGLE) == Some(false)
    });
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    assert!(!library.read(|library| library.adds_to_home_screen(&triangle)));
    library.wait_until("the install's work", |library| library.is_idle());
    assert!(shortcuts.pin_requests.borrow().is_empty());
}

#[test]
fn a_removed_programs_shortcut_is_disabled_and_enabled_once_it_is_installed_again() {
    let library = TestLibrary::new();
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    let shortcuts = library.keeping_shortcuts(true, &[TRIANGLE, SURVEY]);
    library.wait_until("the shortcut of a program not installed disabled", |_| {
        shortcuts.state_of(SURVEY) == Some(false)
    });
    assert_eq!(shortcuts.state_of(TRIANGLE), Some(true));
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    library.update(|library, cx| library.ask_to_remove(&triangle, cx));
    library.answers_yes();
    library.wait_until("the removed program's shortcut disabled", |_| {
        shortcuts.state_of(TRIANGLE) == Some(false)
    });
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    library.wait_until("the shortcut enabled again", |_| {
        shortcuts.state_of(TRIANGLE) == Some(true)
    });
    library.wait_until("the install's work", |library| library.is_idle());
    assert!(
        shortcuts.pin_requests.borrow().is_empty(),
        "an icon on the home screen already is not asked for again"
    );
}

#[test]
fn a_program_only_among_the_recent_ones_is_offered_the_home_screen_when_installed_again() {
    let library = TestLibrary::new();
    let shortcuts = library.keeping_shortcuts(true, &[]);
    shortcuts.keep(TRIANGLE, false);
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    library.wait_until("the pin's request", |_| {
        !shortcuts.pin_requests.borrow().is_empty()
    });
}

#[test]
fn choosing_tabs_points_the_shortcuts_at_waos() {
    let library = TestLibrary::opening(None, false, |_| Vec::new(), |_| {});
    library.installs_after_yes(library.package(
        TRIANGLE,
        "1.0.0",
        waos::testing::installs::EMPTY_COMPONENT,
    ));
    let shortcuts = library.keeping_shortcuts(true, &[TRIANGLE]);
    library.update(|library, cx| library.choose_container(LaunchContainer::Tab, cx));
    library.wait_until("the shortcut pointed at WaOS", |_| {
        shortcuts
            .updates
            .borrow()
            .last()
            .is_some_and(|updated| updated.opens == ShortcutOpens::InsideWaos)
    });
}

#[test]
fn an_open_with_no_certificate_to_sign_its_code_asks_for_one() {
    let library = TestLibrary::signing_without_certificate(|folder| {
        vec![installs::built_app_not_compiled(
            waos_test_programs::TRIANGLE,
            TRIANGLE,
            "Triangle",
            folder,
        )]
    });
    let triangle: ProgramId = TRIANGLE.parse().unwrap();

    library.update(|library, cx| library.open(&triangle, cx));

    turn_until(&library.platform, "the certificate asked for", || {
        library.cell.checkpoint();
        let asking = library.native_code.read(&library.cell.borrow()).asking();
        if asking.is_some() {
            Turn::Done
        } else {
            Turn::Idle
        }
    });
    let said = certificate_dialog::said(library.native_code.read(&library.cell.borrow()));
    assert_eq!(said.map(|said| said.title), Some("No certificate"));
    assert_eq!(
        library.read(|library| library.problem().map(str::to_owned)),
        None,
        "nothing else said"
    );
}

#[test]
fn once_approved_apps_run_interpreted_and_the_approval_is_kept() {
    let library = TestLibrary::interpreting(|_| {
        vec![installs::built_app(
            waos_test_programs::TRIANGLE,
            TRIANGLE,
            "Triangle",
        )]
    });
    let triangle: ProgramId = TRIANGLE.parse().unwrap();
    library.update(|library, cx| library.open(&triangle, cx));
    assert_eq!(
        library.read(question),
        Some(format!("run {TRIANGLE} (Triangle) interpreted"))
    );

    library.answers_yes();

    library.wait_until("Triangle runs", |library| library.is_running(&triangle));
    let kept = Preferences::open(library.folder.path().join("preferences.toml"));
    assert!(kept.get(&RUNS_INTERPRETED), "kept for WaOS's next start");
}
