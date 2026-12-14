//! End-to-end tests for a standard Rust `std` binary compiled for `wasm32-wasip3`
//! (zero manual `wit-bindgen`):
//! - Verifies `std::env`, `std::time::SystemTime`, `std::io::stdin`, `println!`, and `std::fs`.
//! - Verifies `std::process::exit(code)` maps cleanly to `ExitStatus::Exited(code)`.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirHandle, DirRights, HostDirectory};
use waos_cap_random::SeededRandom;
use waos_kernel::{ByteWriter, ExitStatus, RevokeGate, pipe};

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
async fn wasm32_wasip3_rust_std_runs_args_env_clock_stdin_and_fs() {
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));
    let system = System::builder(tokio::runtime::Handle::current())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(SeededRandom::new(1)))
        .build()
        .unwrap();

    let work_dir = tempfile::tempdir().unwrap();
    std::fs::write(work_dir.path().join("input.txt"), "hello std fs\n").unwrap();
    let gate = RevokeGate::new();
    let home = DirHandle::new(
        Arc::new(HostDirectory::open(work_dir.path()).unwrap()),
        DirRights::READ_WRITE,
        gate.token(),
    );

    let (stdin_tx, stdin_rx) = pipe(4);
    let stdout = BufferSink::new();
    let stderr = BufferSink::new();

    let spec = LaunchSpec::new("guest-std")
        .with_stdio(Stdio::custom(stdin_rx, stdout.clone(), stderr.clone()))
        .with_mount("/home", home)
        .with_env_var("WAOS_GREETING", "hi_waos")
        .with_arg("alpha")
        .with_arg("beta");

    let spawned = system
        .launch(waos_test_programs::STD_GUEST, spec)
        .await
        .unwrap();

    stdin_tx.write_chunk(b"from pipe\n".to_vec()).await.unwrap();
    drop(stdin_tx);

    let status = spawned.wait().await;
    let out = stdout.text();
    let err = stderr.text();

    assert_eq!(
        status,
        ExitStatus::Exited(0),
        "stdout:\n{out}\nstderr:\n{err}"
    );
    assert!(err.is_empty(), "stderr:\n{err}");
    assert!(
        out.contains("args=[\"guest-std\", \"alpha\", \"beta\"]\n"),
        "stdout:\n{out}"
    );
    assert!(out.contains("env=hi_waos\n"), "stdout:\n{out}");
    assert!(out.contains("epoch_secs=1700000000\n"), "stdout:\n{out}");
    assert!(out.contains("stdin=from pipe\n"), "stdout:\n{out}");
    assert!(out.contains("read=hello std fs\n"), "stdout:\n{out}");
    assert!(out.contains("write=ok\n"), "stdout:\n{out}");
    assert_eq!(
        std::fs::read_to_string(work_dir.path().join("output.txt")).unwrap(),
        "written by rust std\n"
    );
}

#[tokio::test]
async fn wasm32_wasip3_process_exit_maps_to_exit_status() {
    let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
    let system = System::builder(tokio::runtime::Handle::current())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(SeededRandom::new(1)))
        .build()
        .unwrap();

    let spec = LaunchSpec::new("guest-std")
        .with_stdio(Stdio::with_sinks(BufferSink::new(), BufferSink::new()))
        .with_arg("--exit")
        .with_arg("42");

    let spawned = system
        .launch(waos_test_programs::STD_GUEST, spec)
        .await
        .unwrap();

    assert_eq!(spawned.wait().await, ExitStatus::Exited(42));
}

#[tokio::test]
async fn wasm32_wasip3_remove_dir_all_succeeds_on_rw_and_fails_on_ro_mount() {
    let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
    let system = System::builder(tokio::runtime::Handle::current())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(SeededRandom::new(1)))
        .build()
        .unwrap();

    let rw_dir = tempfile::tempdir().unwrap();
    let rw_nested = rw_dir.path().join("tree/sub/deep");
    std::fs::create_dir_all(&rw_nested).unwrap();
    std::fs::write(rw_nested.join("leaf.txt"), "hello").unwrap();

    let ro_dir = tempfile::tempdir().unwrap();
    let ro_nested = ro_dir.path().join("tree/sub");
    std::fs::create_dir_all(&ro_nested).unwrap();
    std::fs::write(ro_nested.join("keep.txt"), "locked").unwrap();

    let rw_gate = RevokeGate::new();
    let ro_gate = RevokeGate::new();
    let rw_cap = DirHandle::new(
        Arc::new(HostDirectory::open(rw_dir.path()).unwrap()),
        DirRights::READ_WRITE,
        rw_gate.token(),
    );
    let ro_cap = DirHandle::new(
        Arc::new(HostDirectory::open(ro_dir.path()).unwrap()),
        DirRights::READ_ONLY,
        ro_gate.token(),
    );

    // Writable mount: recursive std::fs::remove_dir_all must succeed.
    let stdout = BufferSink::new();
    let stderr = BufferSink::new();
    let spec = LaunchSpec::new("guest-std")
        .with_stdio(Stdio::with_sinks(stdout.clone(), stderr.clone()))
        .with_mount("/data", rw_cap)
        .with_arg("--remove-dir-all")
        .with_arg("/data/tree");
    let spawned = system
        .launch(waos_test_programs::STD_GUEST, spec)
        .await
        .unwrap();
    assert_eq!(
        spawned.wait().await,
        ExitStatus::Exited(0),
        "stdout:\n{}\nstderr:\n{}",
        stdout.text(),
        stderr.text()
    );
    assert!(stdout.text().contains("remove_dir_all=ok"));
    assert!(!rw_dir.path().join("tree").exists());

    // Read-only mount: recursive std::fs::remove_dir_all must fail and preserve files.
    let stdout = BufferSink::new();
    let stderr = BufferSink::new();
    let spec = LaunchSpec::new("guest-std")
        .with_stdio(Stdio::with_sinks(stdout.clone(), stderr.clone()))
        .with_mount("/ro", ro_cap)
        .with_arg("--remove-dir-all")
        .with_arg("/ro/tree");
    let spawned = system
        .launch(waos_test_programs::STD_GUEST, spec)
        .await
        .unwrap();
    assert_eq!(spawned.wait().await, ExitStatus::Exited(1));
    assert!(stderr.text().contains("remove_dir_all_err="));
    assert!(ro_nested.join("keep.txt").exists());
}
