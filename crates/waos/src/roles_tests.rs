//! A role as the user of a test's WaOS meets it: an app that asks for the inspector role is asked
//! about at its start, and once its user refused, it is refused again at its next start without
//! being asked.

use std::future::ready;
use std::path::Path;
use std::sync::Arc;

use futures::FutureExt;
use futures::channel::oneshot;
use tokio::sync::mpsc;
use waos_capabilities::{Answer, AnswerFuture, Question, Role, SettingsClosedFuture, Switch};
use waos_engine::{ProgramEnd, RoleNotGranted};
use waos_headless::testing::WITHIN;
use waos_package::ProgramId;
use waos_services::permissions::{App, Prompts};

use crate::testing::{Setup, installs, start_with_no_windows_asking};
use crate::{AppInstances, OpenConfiguration, Opened, OpenedFor, WaOS};

const INSPECTOR: &str = "dev.example.inspector";

fn inspector_id() -> ProgramId {
    INSPECTOR.parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_refused_at_an_apps_start_is_refused_at_its_next_start_unasked() {
    let folder = tempfile::tempdir().unwrap();
    let (prompts, mut asked) = RolePrompts::new();
    let waos = with_the_inspector(folder.path(), prompts);
    let instances = Arc::clone(waos.app_instances());

    let first = tokio::spawn(open(Arc::clone(&instances)));
    let (role, answer) = tokio::time::timeout(WITHIN, asked.recv())
        .await
        .expect("the user is asked at its start")
        .expect("the prompts live");
    assert_eq!(role, Role::Inspector);
    let _ = answer.send(Some(Answer::Denied));
    let end = tokio::time::timeout(WITHIN, first.await.unwrap());
    let end = end.await.expect("it ends refused");
    assert_eq!(not_granted(end), Some(Role::Inspector));
    gone(&instances).await;

    let again = open(Arc::clone(&instances)).await;
    let end = tokio::time::timeout(WITHIN, async {
        tokio::select! {
            end = again => end,
            _asked = asked.recv() => panic!("asked again: the refusal is not kept"),
        }
    });
    let end = end.await.expect("it ends");
    assert_eq!(not_granted(end), Some(Role::Inspector));
}

/// A test's WaOS kept in memory with the inspector installed, an app that imports
/// `wasdk:inspect`, asking its user through `prompts`.
fn with_the_inspector(folder: &Path, prompts: RolePrompts) -> WaOS {
    let inspector =
        installs::built_app(waos_test_programs::IMPORTS_INSPECT, INSPECTOR, "Inspector");
    let runtime = tokio::runtime::Handle::current();
    let setup = Setup::in_memory(folder, vec![inspector], runtime);
    start_with_no_windows_asking(setup, Arc::new(prompts))
}

/// Opens the inspector for the user, a start of its own, and answers its end.
async fn open(instances: Arc<AppInstances>) -> impl Future<Output = ProgramEnd> {
    let configuration = OpenConfiguration::new(OpenedFor::User);
    let opened = instances.open(&inspector_id(), configuration).await;
    let Ok(Opened::Started { instance, .. }) = opened else {
        panic!("it starts anew");
    };
    async move { instance.ended().await }
}

/// Resolves once the inspector no longer runs.
async fn gone(instances: &AppInstances) {
    let mut running = instances.running();
    let id = inspector_id();
    let waited = running.wait_for(|running| !running.contains_key(&id));
    tokio::time::timeout(WITHIN, waited)
        .await
        .expect("its end is told")
        .expect("the instances live");
}

/// The role the app's end says it was not granted, where it was refused for one.
fn not_granted(end: ProgramEnd) -> Option<Role> {
    match end {
        ProgramEnd::Failed(error) => error.downcast_ref::<RoleNotGranted>().map(|not| not.role()),
        _ => None,
    }
}

/// A role the user is asked about, and the way to answer it.
type RoleAsked = (Role, oneshot::Sender<Option<Answer>>);

/// The user as the test plays them: each role asked about is handed to the test with a way to
/// answer it; the test asks nothing else of them, so anything else is answered by nobody.
struct RolePrompts {
    asked: mpsc::UnboundedSender<RoleAsked>,
}

impl RolePrompts {
    fn new() -> (RolePrompts, mpsc::UnboundedReceiver<RoleAsked>) {
        let (asked, heard) = mpsc::unbounded_channel();
        (RolePrompts { asked }, heard)
    }
}

impl Prompts for RolePrompts {
    fn ask(&self, _app: &App, _question: Question) -> AnswerFuture {
        Box::pin(ready(None))
    }

    fn ask_to_open_links(&self, _app: &App, _scheme: &str) -> AnswerFuture {
        Box::pin(ready(None))
    }

    fn ask_for_role(&self, _app: &App, role: Role) -> AnswerFuture {
        let (answer, answered) = oneshot::channel();
        let _ = self.asked.send((role, answer));
        Box::pin(answered.map(|answer| answer.unwrap_or(None)))
    }

    fn open_settings(&self, _app: &App, _switch: Switch) -> SettingsClosedFuture {
        Box::pin(ready(()))
    }
}
