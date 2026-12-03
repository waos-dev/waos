//! A command as an app installed in a test's WaOS meets it: a tool installed with `commands`
//! shows at `/bin`, and an app starts it from there, running the tool's installed code.

use std::sync::Arc;

use waos_engine::ExitStatus;
use waos_headless::testing::WITHIN;
use waos_package::ProgramId;

use crate::testing::{Setup, installs, start_with_no_windows};
use crate::{OpenConfiguration, Opened, OpenedFor};

const PROCESSES: &str = "dev.example.processes";

#[tokio::test(flavor = "multi_thread")]
async fn an_app_starts_an_installed_tools_command_from_bin() {
    let folder = tempfile::tempdir().unwrap();
    let echo = installs::built_tool(
        waos_test_programs::ECHO_COMMAND,
        "dev.example.echo",
        "Echo",
        &["echo"],
    );
    let processes = installs::built_app(waos_test_programs::PROCESSES, PROCESSES, "Processes");
    let runtime = tokio::runtime::Handle::current();
    let setup = Setup::in_memory(folder.path(), vec![echo, processes], runtime);
    let waos = Arc::new(start_with_no_windows(setup));

    let mut configuration = OpenConfiguration::new(OpenedFor::Development);
    configuration.arguments = vec!["exit-code".to_owned()];
    let app: ProgramId = PROCESSES.parse().unwrap();
    let opened = waos
        .handle()
        .apps()
        .unwrap()
        .open(&app, configuration)
        .await;
    let Ok(Opened::Started { instance, .. }) = opened else {
        panic!("it starts");
    };
    let end = tokio::time::timeout(WITHIN, instance.wait()).await;
    let end = end.expect("it ends");
    assert!(matches!(end, ExitStatus::Exited(3)), "{end:?}");
}
