//! What the tests of a program's network share: the tests' grants of the network and the local
//! network, which a test sets as the user would, and a program run with them, what it is to reach
//! written in its `/data`, and what it prints.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use tempfile::TempDir;
use waos_capabilities::{DomainRule, NetworkGrant, ProgramFolders};
use waos_engine::{AppInstance, ProgramEnd, ProgramEnvironment, ProgramGrants};

use crate::test_shell::engine_with_shell;
use crate::test_shell::{RecordedOutput, TestGrants, TestShell, config, printing_to, within};

pub fn any() -> NetworkGrant {
    NetworkGrant {
        on: true,
        domains: DomainRule::Any,
    }
}

pub fn off() -> NetworkGrant {
    NetworkGrant {
        on: false,
        domains: DomainRule::Any,
    }
}

pub fn only(names: &[&str]) -> NetworkGrant {
    NetworkGrant {
        on: true,
        domains: DomainRule::Only(names.iter().map(|name| name.parse().unwrap()).collect()),
    }
}

/// Grants of nothing but `network` and the local network, `local_network` saying whether it is
/// on.
pub fn granting(network: NetworkGrant, local_network: bool) -> Arc<TestGrants> {
    let grants = TestGrants::new();
    grants.set_network(network);
    grants.set_local_network(local_network);
    grants
}

/// The program's `/data/port`: where its test's server answers.
pub fn port_of(port: u16) -> [(&'static str, Vec<u8>); 1] {
    [("port", port.to_string().into_bytes())]
}

/// A program running with grants of the test's, and what it prints.
pub struct Run {
    running: AppInstance,
    pub output: Arc<RecordedOutput>,
    /// Its own folders, gone with the run.
    _folders: TempDir,
}

impl Run {
    /// Runs the program at `component` with `grants`, each of `data`'s files written in its
    /// `/data` under its name.
    pub fn start(component: &str, grants: &Arc<TestGrants>, data: &[(&str, Vec<u8>)]) -> Run {
        let folders = TempDir::new().unwrap();
        let data_folder = folders.path().join("data");
        fs::create_dir_all(&data_folder).unwrap();
        for (name, contents) in data {
            fs::write(data_folder.join(name), contents).unwrap();
        }
        let data = data_folder;
        let shell = TestShell::new();
        let engine = engine_with_shell(config(), shell.shell(), shell.device()).unwrap();
        let program = engine
            .load(
                Path::new(component),
                &waos_test_programs::code_of(component),
            )
            .unwrap();
        let output = Arc::new(RecordedOutput::default());
        let environment = ProgramEnvironment {
            grants: Some(Arc::clone(grants) as Arc<dyn ProgramGrants>),
            folders: Some(ProgramFolders {
                data,
                cache: folders.path().join("cache"),
            }),
            ..printing_to(&output)
        };
        let running = engine.run(&program, environment).unwrap();
        Run {
            running,
            output,
            _folders: folders,
        }
    }

    /// Waits until the program returned, failing when it ended otherwise.
    pub fn returned(&self) {
        let end = within(self.running.ended());
        assert!(
            matches!(end, ProgramEnd::Returned(Ok(()))),
            "{end:?}: {:#?}",
            self.output.lines()
        );
    }
}
