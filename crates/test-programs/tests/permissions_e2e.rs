//! End-to-end tests for dynamic permission brokerage (`waos:permissions/broker@0.1.0`),
//! package listing (`waos:packages/store@0.1.0`), and `waos_boot::System`:
//! - Guest starts with zero package/spawn capabilities.
//! - When `Prompter` denies, `/svc/packages.read` stays absent and `list_packages` fails.
//! - When `Prompter` approves, capabilities are dynamically bound into `ProcessHandle::namespace()`,
//!   `list_packages` succeeds, and `spawn("pkg://demo")` runs cleanly.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirHandle, DirRights, HostDirectory};
use waos_cap_packages::DirPackageStore;
use waos_cap_permissions::{AlwaysAllow, AlwaysDeny, Prompter};
use waos_cap_random::SeededRandom;
use waos_kernel::{ByteWriter, ExitStatus, RevokeGate};

struct BufferSink(Mutex<Vec<u8>>);

impl BufferSink {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Vec::new())))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[async_trait]
impl ByteWriter for BufferSink {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.0.lock().unwrap().extend_from_slice(&bytes);
        Ok(())
    }
}

fn setup_demo_package_dir() -> tempfile::TempDir {
    let pkgs_root = tempfile::tempdir().unwrap();
    let demo_pkg = pkgs_root.path().join("demo");
    std::fs::create_dir_all(demo_pkg.join("bin")).unwrap();
    std::fs::copy(
        waos_test_programs::DEMO_GUEST,
        demo_pkg.join("bin/demo.wasm"),
    )
    .unwrap();
    std::fs::write(
        demo_pkg.join("manifest.toml"),
        r#"
id = "demo"
name = "Demo Package"
default = "main"

[components.main]
entry = "bin/demo.wasm"
presentation = "terminal"
"#,
    )
    .unwrap();
    pkgs_root
}

async fn run_permissions_guest(prompter: Arc<dyn Prompter>) -> (ExitStatus, String) {
    let pkgs_root = setup_demo_package_dir();
    let store = Arc::new(DirPackageStore::new(Arc::new(
        HostDirectory::open(pkgs_root.path()).unwrap(),
    )));
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));

    let system = System::builder(tokio::runtime::Handle::current())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(SeededRandom::new(7)))
        .with_packages(store)
        .with_prompter(prompter)
        .build()
        .unwrap();

    let work_dir = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let home_gate = RevokeGate::new();
    let home = DirHandle::new(
        Arc::new(HostDirectory::open(work_dir.path()).unwrap()),
        DirRights::READ_WRITE,
        home_gate.token(),
    );

    let spec = LaunchSpec::new("permissions-guest")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()))
        .with_mount("/home", home);

    let spawned = system
        .launch(waos_test_programs::PERMISSIONS_GUEST, spec)
        .await
        .unwrap();

    (spawned.wait().await, stdout.text())
}

#[tokio::test]
async fn dynamic_permission_denied_keeps_capability_absent() {
    let (status, out) = run_permissions_guest(Arc::new(AlwaysDeny)).await;
    assert_eq!(status, ExitStatus::Exited(0), "stdout:\n{out}");
    assert_eq!(out, "DENIED\n");
}

#[tokio::test]
async fn dynamic_permission_approved_binds_namespace_and_spawns_pkg() {
    let (status, out) = run_permissions_guest(Arc::new(AlwaysAllow)).await;
    assert_eq!(status, ExitStatus::Exited(0), "stdout:\n{out}");
    assert!(out.contains("PACKAGES:demo\n"), "stdout:\n{out}");
    assert!(out.contains("SPAWNED:ok\n"), "stdout:\n{out}");
}
