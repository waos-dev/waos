//! End-to-end tests for multi-component packages (`pkg://<id>` and `pkg://<id>#<component>`):
//! - Wasm component `pkg://demo#spawner` spawns `pkg://demo` (default component).
//! - Spawned component automatically receives its own read-only `/fs/pkg` mount.
//! - Revoking `ScopedPackageStore` immediately blocks subsequent `spawn("pkg://demo")`.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use waos_bridge_waos_kernel::with_spawner;
use waos_bridge_wasi_cli::{EmptyStdin, with_stdio};
use waos_bridge_wasi_clocks::with_clocks;
use waos_bridge_wasi_fs::mount;
use waos_bridge_wasi_random::with_random;
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirHandle, DirRights, HostDirectory};
use waos_cap_packages::{DirPackageStore, ScopedPackageStore};
use waos_cap_random::SeededRandom;
use waos_cap_spawn::{LocalSpawner, SchemeResolver, Spawner};
use waos_kernel::{ByteWriter, ExitStatus, Kernel, ProcessEnv, RevokeGate};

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

#[tokio::test]
async fn multi_component_package_spawns_via_pkg_scheme_and_mounts_readonly_pkg_dir() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let runner = Arc::new(waos_boot::wasm_runner().unwrap());

    // Build a multi-component package `demo` on disk with `main` (default) and `spawner`.
    let pkgs_root = tempfile::tempdir().unwrap();
    let demo_pkg = pkgs_root.path().join("demo");
    std::fs::create_dir_all(demo_pkg.join("bin")).unwrap();
    std::fs::create_dir_all(demo_pkg.join("assets")).unwrap();

    std::fs::copy(
        waos_test_programs::DEMO_GUEST,
        demo_pkg.join("bin/demo.wasm"),
    )
    .unwrap();
    std::fs::copy(
        waos_test_programs::SPAWNER_GUEST,
        demo_pkg.join("bin/spawner.wasm"),
    )
    .unwrap();
    std::fs::write(demo_pkg.join("assets/greeting.txt"), "hello package").unwrap();
    std::fs::write(
        demo_pkg.join("manifest.toml"),
        r#"
id = "demo"
name = "Demo Multi-Component Package"
default = "main"

[components.main]
entry = "bin/demo.wasm"
presentation = "terminal"

[components.spawner]
entry = "bin/spawner.wasm"
presentation = "terminal"
"#,
    )
    .unwrap();

    let dir_store = Arc::new(DirPackageStore::new(Arc::new(
        HostDirectory::open(pkgs_root.path()).unwrap(),
    )));
    let pkg_gate = RevokeGate::new();
    let scoped_store = Arc::new(ScopedPackageStore::all(dir_store, pkg_gate.token()));

    let pkg_resolver = Arc::new(waos_boot::package_resolver(scoped_store, runner));
    let scheme_resolver = Arc::new(SchemeResolver::new().with_scheme("pkg", pkg_resolver));
    let spawner = Arc::new(LocalSpawner::new(scheme_resolver));

    let work_dir = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));
    let home_gate = RevokeGate::new();
    let home = DirHandle::new(
        Arc::new(HostDirectory::open(work_dir.path()).unwrap()),
        DirRights::READ_WRITE,
        home_gate.token(),
    );

    let env = with_stdio(
        ProcessEnv::new(),
        Arc::new(EmptyStdin),
        stdout.clone(),
        BufferSink::new(),
    );
    let env = with_clocks(env, clock.clone(), clock);
    let env = with_random(env, Arc::new(SeededRandom::new(77)));
    let env = with_spawner(env, spawner.clone());
    let env = mount(env, "/home", home)
        .unwrap()
        .arg("spawner")
        .arg("pkg://demo");

    // Launch `pkg://demo#spawner`, which in turn spawns `pkg://demo` (resolving to default `main`).
    let root_job = kernel.root_job();
    let spawned = spawner
        .spawn(&root_job, "pkg://demo#spawner", "spawner", env)
        .await
        .unwrap();

    assert_eq!(spawned.wait().await, ExitStatus::Exited(0));
    let out = stdout.text();
    // Child automatically received its own read-only `/pkg` mount alongside `/home`!
    assert!(out.contains("\"/pkg\""), "stdout:\n{out}");
    assert!(out.contains("\"/home\""), "stdout:\n{out}");
    assert!(work_dir.path().join("demo.txt").exists());

    // Revoking the package store gate immediately blocks any further `pkg://` spawn.
    pkg_gate.revoke();
    let blocked = spawner
        .spawn(&root_job, "pkg://demo", "after-revoke", ProcessEnv::new())
        .await;
    assert!(blocked.is_err());
}
