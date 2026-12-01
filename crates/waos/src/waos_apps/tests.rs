//! Opening an app in a test's WaOS kept in memory, its apps prefilled from the test programs'
//! builds: an app opened again runs once, and is told so; a launch replaces the instance running;
//! a tool opened from an icon is refused, one opened for files runs; an
//! update or a removal of a running app stops its instance first; an app opened while it installs
//! opens once it is installed; an open whose code this engine has not compiled is told
//! optimizing while it compiles; and an open compiles only code that is not current, never code
//! that fails to load.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::services::packages::{AppInMemory, CodeCompiler};
use futures::FutureExt as _;
use waos_dev_protocol::{RunEnd, RunEvent};
use waos_engine::ExitStatus;
use waos_package::{Manifest, ProgramId, ProgramKind};

use crate::launch_outputs::Frames;
use crate::testing::Setup;
use crate::testing::installs::{self, HeldCompiler};
use crate::testing::start_with_no_windows;
use crate::{EngineCompiler, OpenConfiguration, OpenError, OpenStage, Opened, OpenedFor, WaOS};

const FOREVER: &str = "dev.example.forever";
/// The code file an engine of other settings writes: a code folder names each by the settings'
/// hash.
const OTHER_ENGINES_CODE: &str = "0000000000000000.cwasm";

fn forever_id() -> ProgramId {
    FOREVER.parse().unwrap()
}

/// Forever, built, which runs until it is stopped.
fn forever() -> AppInMemory {
    installs::built_app(waos_test_programs::FOREVER, FOREVER, "Forever")
}

/// A test's WaOS kept in memory, with `apps` installed, their own folders in `folder`.
fn started_with(folder: &Path, apps: Vec<AppInMemory>) -> WaOS {
    let runtime = tokio::runtime::Handle::current();
    start_with_no_windows(Setup::in_memory(folder, apps, runtime))
}

/// What `output` heard last, once its run ended.
async fn last_heard(output: Arc<Frames>) -> Option<RunEvent> {
    let mut last = None;
    while let Some(event) = output.next().await {
        last = Some(event);
    }
    last
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_opened_again_runs_once() {
    let folder = tempfile::tempdir().unwrap();
    let started = started_with(folder.path(), vec![forever()]);
    let user = || OpenConfiguration::new(OpenedFor::User);

    let apps = started.handle().apps().unwrap();
    let first = apps.open(&forever_id(), user()).await;
    let again = apps.open(&forever_id(), user()).await;

    let (first, again) = (first.expect("it opens"), again.expect("it opens again"));
    assert!(matches!(again, Opened::RunningAlready(_)), "nothing starts");
    assert!(
        again.instance() == first.instance(),
        "the running one found"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launch_replaces_the_instance_running() {
    let folder = tempfile::tempdir().unwrap();
    let started = started_with(folder.path(), vec![forever()]);
    let (instances, id) = (started.handle().apps().unwrap(), forever_id());
    let user = OpenConfiguration::new(OpenedFor::User);
    instances.open(&id, user).await.expect("it opens");
    let output = instances.output(&id).expect("its output").attach();

    let launch = OpenConfiguration {
        replaces_running: true,
        ..OpenConfiguration::new(OpenedFor::Development)
    };
    let launched = instances.open(&id, launch).await.expect("it launches");

    assert!(matches!(launched, Opened::Started { .. }), "started anew");
    assert_eq!(
        last_heard(output).await,
        Some(RunEvent::Ended(RunEnd::Replaced)),
        "the one before ends replaced"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_opened_from_an_icon_is_refused_and_one_opened_for_files_runs() {
    let folder = tempfile::tempdir().unwrap();
    let mut tool = forever();
    tool.program.manifest = tool.program.manifest.with_kind(ProgramKind::Tool);
    let started = started_with(folder.path(), vec![tool]);
    let (instances, id) = (started.handle().apps().unwrap(), forever_id());

    let from_an_icon = instances.open(&id, OpenConfiguration::new(OpenedFor::User));
    assert!(matches!(from_an_icon.await, Err(OpenError::Tool(_))));
    assert!(instances.instance(&id).is_none(), "it never runs");

    let for_files = instances.open(&id, OpenConfiguration::new(OpenedFor::HandOver));
    for_files.await.expect("it opens");
    assert!(instances.instance(&id).is_some(), "it runs");
}

/// Forever's manifest at `version`, as its development builds are.
fn forever_at(version: &str) -> Manifest {
    Manifest::new(forever_id(), "Forever", version.parse().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_of_a_running_app_stops_its_instance_first_and_waits_for_it() {
    let folder = tempfile::tempdir().unwrap();
    let id = forever_id().development();
    let built = installs::built_app(waos_test_programs::FOREVER, id.as_str(), "Forever");
    let started = started_with(folder.path(), vec![built]);
    let (instances, updating) = (started.handle().apps().unwrap(), started.handle());
    let configuration = OpenConfiguration::new(OpenedFor::Development);
    let opened = instances.open(&id, configuration).await.expect("it opens");
    let before = opened.instance().clone();
    let output = instances.output(&id).expect("its output").attach();

    let update = tokio::task::spawn_blocking(move || {
        let forever = waos_test_programs::FOREVER;
        installs::install_development(&updating, forever_at("0.2.0"), forever)
    });
    update.await.expect("the update is installed");

    assert!(
        matches!(before.wait().now_or_never(), Some(ExitStatus::Stopped)),
        "the instance had ended by the time the update was in place"
    );
    assert!(instances.instance(&id).is_none(), "and is out of the list");
    assert_eq!(
        last_heard(output).await,
        Some(RunEvent::Ended(RunEnd::Replaced)),
        "it ends replaced"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_of_a_running_app_stops_its_instance_first_and_waits_for_it() {
    let folder = tempfile::tempdir().unwrap();
    let started = started_with(folder.path(), vec![forever()]);
    let (instances, id) = (started.handle().apps().unwrap(), forever_id());
    let configuration = OpenConfiguration::new(OpenedFor::User);
    let opened = instances.open(&id, configuration).await.expect("it opens");
    let before = opened.instance().clone();
    let output = instances.output(&id).expect("its output").attach();

    let packages = started.handle().packages().unwrap();
    packages.remove(&id).await.expect("it is removed");

    assert!(
        matches!(before.wait().now_or_never(), Some(ExitStatus::Stopped)),
        "the instance had ended by the time it was removed"
    );
    assert!(instances.instance(&id).is_none(), "and is out of the list");
    assert_eq!(
        last_heard(output).await,
        Some(RunEvent::Ended(RunEnd::Stopped)),
        "it ends stopped"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_is_told_optimizing_while_its_code_compiles() {
    let folder = tempfile::tempdir().unwrap();
    let app = installs::built_app_not_compiled(
        waos_test_programs::FOREVER,
        FOREVER,
        "Forever",
        folder.path(),
    );
    let compiler = Arc::new(HeldCompiler::default());
    let mut setup = Setup::in_memory(folder.path(), vec![app], tokio::runtime::Handle::current());
    setup.config.install_compiler = Arc::clone(&compiler) as Arc<dyn CodeCompiler>;
    let started = start_with_no_windows(setup);
    let (instances, id) = (started.handle().apps().unwrap(), forever_id());
    let mut opening = instances.opening();
    let held = compiler.hold();

    let open = tokio::spawn({
        let (waos, id) = (started.handle(), id.clone());
        async move {
            let configuration = OpenConfiguration::new(OpenedFor::User);
            waos.apps()
                .unwrap()
                .open(&id, configuration)
                .await
                .map(|_| ())
        }
    });
    opening
        .wait_for(|stages| stages.get(&id) == Some(&OpenStage::Optimizing))
        .await
        .expect("told optimizing while it compiles");
    drop(held);

    open.await.unwrap().expect("it opens once compiled");
    assert!(instances.instance(&id).is_some(), "it runs");
    assert!(instances.opening().borrow().is_empty(), "no open under way");
}

/// An open made while its app installs waits for the install, and opens what it installed, which
/// the install then leaves running, rather than the version it replaces, which it would stop.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_opened_while_it_installs_opens_once_it_is_installed() {
    let folder = tempfile::tempdir().unwrap();
    let id = forever_id().development();
    let compiler = Arc::new(HeldCompiler::default());
    let mut setup = Setup::on_files(folder.path(), tokio::runtime::Handle::current());
    setup.config.install_compiler = Arc::clone(&compiler) as Arc<dyn CodeCompiler>;
    let started = start_with_no_windows(setup);
    installs::install_development(
        &started.handle(),
        forever_at("0.1.0"),
        waos_test_programs::FOREVER,
    );
    let held = compiler.hold();
    let component = std::fs::read(waos_test_programs::FOREVER).unwrap();
    let (packages, update) = (started.handle().packages().unwrap(), forever_at("0.2.0"));
    let installing = packages.install_development(&update, &[0; 32], Some(component), None);
    let session = installing.await.unwrap().expect("the install begins");
    let mut opening = started.handle().apps().unwrap().opening();

    let open = tokio::spawn({
        let (waos, id) = (started.handle(), id.clone());
        async move {
            let configuration = OpenConfiguration::new(OpenedFor::User);
            let opened = waos.apps().unwrap().open(&id, configuration).await;
            opened.map(|opened| opened.instance().clone())
        }
    });
    opening
        .wait_for(|stages| stages.contains_key(&id))
        .await
        .expect("the open begins");
    drop(held);

    let installed = session.finished().await.expect("the update installs");
    let instance = open.await.unwrap().expect("it opens");
    assert_eq!(installed.manifest.version().to_string(), "0.2.0");
    assert!(
        instance.wait().now_or_never().is_none(),
        "the instance opened is the update's, which the install did not stop"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_once_shut_down_has_begun_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let started = started_with(folder.path(), vec![forever()]);
    let instances = started.handle().apps().unwrap();

    started.services().app_instances.shut_down().await;
    let opened = instances
        .open(&forever_id(), OpenConfiguration::new(OpenedFor::User))
        .await;

    assert!(matches!(opened, Err(OpenError::ShuttingDown(_))), "refused");
    assert!(instances.instance(&forever_id()).is_none(), "nothing runs");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_under_way_as_shut_down_begins_starts_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let app = installs::built_app_not_compiled(
        waos_test_programs::FOREVER,
        FOREVER,
        "Forever",
        folder.path(),
    );
    let compiler = Arc::new(HeldCompiler::default());
    let mut setup = Setup::in_memory(folder.path(), vec![app], tokio::runtime::Handle::current());
    setup.config.install_compiler = Arc::clone(&compiler) as Arc<dyn CodeCompiler>;
    let started = start_with_no_windows(setup);
    let (instances, id) = (started.handle().apps().unwrap(), forever_id());
    let mut opening = instances.opening();
    let held = compiler.hold();
    let open = tokio::spawn({
        let (waos, id) = (started.handle(), id.clone());
        async move {
            let configuration = OpenConfiguration::new(OpenedFor::User);
            waos.apps()
                .unwrap()
                .open(&id, configuration)
                .await
                .map(|_| ())
        }
    });
    opening
        .wait_for(|stages| stages.get(&id) == Some(&OpenStage::Optimizing))
        .await
        .expect("the open is under way");

    started.services().app_instances.shut_down().await;
    drop(held);

    let opened = open.await.unwrap();
    assert!(matches!(opened, Err(OpenError::ShuttingDown(_))), "refused");
    assert!(instances.instance(&id).is_none(), "nothing runs");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_opened_again_by_the_user_is_told_so_with_a_request_to_open_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let id: ProgramId = "dev.example.opener".parse().unwrap();
    let opener = installs::built_app(waos_test_programs::OPENER, id.as_str(), "Opener");
    let started = started_with(folder.path(), vec![opener]);
    let apps = started.handle().apps().unwrap();
    let user = || OpenConfiguration::new(OpenedFor::User);
    apps.open(&id, user()).await.expect("it opens");
    let output = apps.output(&id).expect("its output").attach();

    let again = apps.open(&id, user()).await.expect("it opens again");

    assert!(matches!(again, Opened::RunningAlready(_)), "nothing starts");
    let mut written = String::new();
    while !written.contains("open request: 0 files, 0 links") {
        match output.next().await.expect("it runs on") {
            RunEvent::Output { bytes, .. } => written.push_str(&String::from_utf8_lossy(&bytes)),
            other => assert!(matches!(other, RunEvent::Started), "{other:?}"),
        }
    }
}

/// A test's WaOS kept in memory with `app` installed, its compiles held and counted by `compiler`.
fn started_compiling_with(folder: &Path, app: AppInMemory, compiler: &Arc<HeldCompiler>) -> WaOS {
    let mut setup = Setup::in_memory(folder, vec![app], tokio::runtime::Handle::current());
    setup.config.install_compiler = Arc::clone(compiler) as Arc<dyn CodeCompiler>;
    start_with_no_windows(setup)
}

/// Forever, its code folder in `folder` holding only what `fill` writes there.
fn forever_with_code(folder: &Path, fill: impl FnOnce(&Path)) -> AppInMemory {
    let app =
        installs::built_app_not_compiled(waos_test_programs::FOREVER, FOREVER, "Forever", folder);
    let code = app.version.as_ref().expect("a version").code();
    fs::create_dir_all(&code).unwrap();
    fill(&code);
    app
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_with_current_code_compiles_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let compiler = Arc::new(HeldCompiler::default());
    let started = started_compiling_with(folder.path(), forever(), &compiler);

    let opened = (started.handle().apps().unwrap())
        .open(&forever_id(), OpenConfiguration::new(OpenedFor::User))
        .await;

    opened.expect("it opens");
    assert_eq!(compiler.compiles(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_after_the_engine_settings_changed_compiles_once_told_optimizing() {
    let folder = tempfile::tempdir().unwrap();
    // Code an engine of other settings compiled, as before an update of WaOS changed them: its
    // file is named for that engine's settings.
    let app = forever_with_code(folder.path(), |code| {
        fs::write(code.join(OTHER_ENGINES_CODE), b"another engine's code").unwrap();
    });
    let compiler = Arc::new(HeldCompiler::default());
    let started = started_compiling_with(folder.path(), app, &compiler);
    let (apps, id) = (started.handle().apps().unwrap(), forever_id());
    let mut opening = apps.opening();
    let held = compiler.hold();

    let open = tokio::spawn({
        let (waos, id) = (started.handle(), id.clone());
        async move {
            let configuration = OpenConfiguration::new(OpenedFor::User);
            waos.apps()
                .unwrap()
                .open(&id, configuration)
                .await
                .map(|_| ())
        }
    });
    opening
        .wait_for(|stages| stages.get(&id) == Some(&OpenStage::Optimizing))
        .await
        .expect("told optimizing while it compiles");
    drop(held);

    open.await.unwrap().expect("it opens once compiled");
    assert_eq!(compiler.compiles(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_whose_code_fails_to_load_is_refused_without_compiling() {
    let folder = tempfile::tempdir().unwrap();
    // This engine's code file, by its name, damaged.
    let app = forever_with_code(folder.path(), |code| {
        installs::test_compiler()
            .compile(Path::new(waos_test_programs::FOREVER), code)
            .unwrap();
        for file in fs::read_dir(code).unwrap() {
            let file = file.unwrap().path();
            fs::remove_file(&file).unwrap();
            fs::write(&file, b"not code").unwrap();
        }
    });
    let compiler = Arc::new(HeldCompiler::default());
    let started = started_compiling_with(folder.path(), app, &compiler);

    let opened = (started.handle().apps().unwrap())
        .open(&forever_id(), OpenConfiguration::new(OpenedFor::User))
        .await;

    assert!(matches!(opened, Err(OpenError::Failed(_))), "refused");
    assert_eq!(compiler.compiles(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_whose_code_has_no_certificate_to_be_signed_with_says_so() {
    let folder = tempfile::tempdir().unwrap();
    let app = forever_with_code(folder.path(), |_| {});
    let mut setup = Setup::in_memory(folder.path(), vec![app], tokio::runtime::Handle::current());
    let compiler = installs::compiler_without_certificate();
    setup.config.compiler = compiler.clone();
    setup.config.install_compiler = Arc::new(EngineCompiler(compiler));
    let started = start_with_no_windows(setup);

    let opened = (started.handle().apps().unwrap())
        .open(&forever_id(), OpenConfiguration::new(OpenedFor::User))
        .await;

    assert!(
        matches!(&opened, Err(OpenError::NoCertificate(app)) if *app == forever_id()),
        "{:?}",
        opened.err()
    );
}
