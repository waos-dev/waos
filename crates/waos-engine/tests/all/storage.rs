//! What an inspector reads of a program's storage: the folders it sees at paths of its own, and
//! the entries of one of them, resolved through its mounts; and a path that tries to leave its
//! mount, refused; and the commands every process sees in `/bin`, as the system's. The inspector
//! is `examples/inspect`, which asks the device it sees for the first running program's mounts and
//! reads one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::{self, BoxFuture};
use futures::stream::{self, BoxStream};
use futures::{FutureExt, StreamExt};
use waos_capabilities::wit::wasdk::inspect::devices::{Program, ProgramChange, StartError};
use waos_capabilities::{
    AppFiles, AppHold, InspectedApps, InstalledCommand, InstalledCommands, ProgramFolders,
};
use waos_engine::{Answer, ExitStatus, ProcessEnvironment, ProgramGrants, Role};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{RecordedOutput, TestGrants, TestShell, config, printing_to, within};

/// The programs an inspector sees here: one running, with its own folders.
struct StoragePrograms {
    folders: ProgramFolders,
}

impl InspectedApps for StoragePrograms {
    fn device_name(&self) -> String {
        "Test device".to_owned()
    }

    fn apps(&self) -> BoxFuture<'static, Vec<Program>> {
        future::ready(vec![Program {
            id: "dev.example.storage".to_owned(),
            name: "Storage".to_owned(),
            version: None,
            running: true,
        }])
        .boxed()
    }

    fn app_changes(&self) -> BoxStream<'static, ProgramChange> {
        stream::pending().boxed()
    }

    fn icon(&self, _id: &str) -> BoxFuture<'static, Option<Vec<u8>>> {
        future::ready(None).boxed()
    }

    fn start_held(&self, _id: &str) -> BoxFuture<'static, Result<AppHold, StartError>> {
        future::ready(Err(StartError::Unknown)).boxed()
    }

    fn end(&self, _id: &str) -> BoxFuture<'static, ()> {
        future::ready(()).boxed()
    }

    fn files(&self, id: &str) -> Option<AppFiles> {
        (id == "dev.example.storage").then(|| AppFiles {
            folders: Some(self.folders.clone()),
            grants: None,
        })
    }
}

#[test]
fn an_inspector_reads_a_programs_mounts_and_a_folders_entries_and_no_path_out_of_one() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    let cache = folder.path().join("cache");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::write(data.join("notes.txt"), b"abc").unwrap();
    fs::create_dir(data.join("sub")).unwrap();
    let folders = ProgramFolders {
        data: data.clone(),
        cache: cache.clone(),
    };

    let said = inspected(folders, None);
    assert!(
        said.contains(&format!(
            "mount /data MountKind::OwnData writable=true at {}",
            data.display()
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "mount /cache MountKind::OwnCache writable=true at {}",
            cache.display()
        )),
        "{said}"
    );
    assert!(
        said.contains("entry sub folder=true size=None modified=true"),
        "a folder has no size, and the system keeps its time: {said}"
    );
    assert!(
        said.contains("entry notes.txt folder=false size=Some(3) modified=true"),
        "a file's size and time: {said}"
    );
    assert!(
        said.contains("escape refused: not permitted"),
        "a path out of its mount is refused: {said}"
    );
    assert!(!said.contains("escape read"), "{said}");
}

#[test]
fn an_inspector_sees_each_command_in_bin_as_the_systems_read_only() {
    let folder = tempfile::tempdir().unwrap();
    let folders = ProgramFolders {
        data: folder.path().join("data"),
        cache: folder.path().join("cache"),
    };
    let component = folder.path().join("echo.wasm");
    fs::write(&component, b"").unwrap();
    let commands = OneCommand {
        component: component.clone(),
    };

    let said = inspected(folders, Some(Arc::new(commands)));
    assert!(
        said.contains(&format!(
            "mount /bin/echo MountKind::System writable=false at {}",
            component.display()
        )),
        "{said}"
    );
}

/// What `examples/inspect` says of a program with its own `folders`, run where `commands` are
/// installed.
fn inspected(folders: ProgramFolders, commands: Option<Arc<dyn InstalledCommands>>) -> String {
    let shell = TestShell::new();
    let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
    let inspect = engine
        .load(
            Path::new(waos_test_programs::INSPECT),
            &crate::test_shell::code_of(waos_test_programs::INSPECT),
        )
        .unwrap();
    let output = Arc::new(RecordedOutput::default());
    let environment = ProcessEnvironment {
        grants: Some(inspector()),
        inspected: Some(Arc::new(StoragePrograms { folders })),
        commands,
        ..printing_to(&output)
    };
    let running = engine.run(&inspect, environment).unwrap();
    let end = within(running.wait());
    assert!(matches!(end, ExitStatus::Exited(0)), "{end:?}");
    output.lines().join("\n")
}

/// One command installed, `echo`, whose component is `component`.
struct OneCommand {
    component: PathBuf,
}

impl InstalledCommands for OneCommand {
    fn changes(&self) -> u64 {
        0
    }

    fn commands(&self) -> Vec<InstalledCommand> {
        vec![InstalledCommand {
            name: "echo".to_owned(),
            component: self.component.clone(),
            code: self.component.clone(),
        }]
    }
}

/// The tests' grants of the inspector role, and nothing else.
fn inspector() -> Arc<dyn ProgramGrants> {
    let grants = TestGrants::new();
    grants.set_role(Role::Inspector, Answer::Granted);
    grants
}
