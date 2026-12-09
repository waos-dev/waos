//! Deterministic, zero-sleep end-to-end tests running real WASI 0.3 guest components.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::Notify;
use waos_bridge_wasi_cli::{CliBridge, OutputSink, with_stdio};
use waos_bridge_wasi_clocks::{ClocksBridge, with_clocks};
use waos_bridge_wasi_fs::{FilesystemBridge, mount};
use waos_bridge_wasi_random::{RandomBridge, with_random};
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirCap, DirRights, HostDirectory};
use waos_cap_random::{RandomSource, SeededRandom};
use waos_kernel::{ExitStatus, Kernel, ProcessEnv, RevokeGate};
use waos_runner_wasm::{Program, Runner};

struct BufferSink {
    buf: Mutex<Vec<u8>>,
    changed: Notify,
}

impl BufferSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            buf: Mutex::new(Vec::new()),
            changed: Notify::new(),
        })
    }

    fn text(&self) -> String {
        let guard = self.buf.lock().unwrap();
        String::from_utf8_lossy(&guard).into_owned()
    }

    async fn wait_for_substring(&self, needle: &str) {
        loop {
            let notified = self.changed.notified();
            if self.text().contains(needle) {
                return;
            }
            notified.await;
        }
    }
}

#[async_trait]
impl OutputSink for BufferSink {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.buf.lock().unwrap().extend_from_slice(&bytes);
        self.changed.notify_waiters();
        Ok(())
    }
}

fn build_runner_and_demo() -> (Runner, Program) {
    let runner = Runner::builder()
        .interface(FilesystemBridge)
        .interface(CliBridge)
        .interface(ClocksBridge)
        .interface(RandomBridge)
        .build()
        .unwrap();
    let bytes = std::fs::read(waos_test_programs::DEMO_GUEST).unwrap();
    let program = runner.compile(&bytes).unwrap();
    (runner, program)
}

#[tokio::test]
async fn demo_guest_rw_with_simulated_clock_and_seeded_random() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let (runner, program) = build_runner_and_demo();

    let tmp = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let stderr = BufferSink::new();
    let wall_start = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let clock = Arc::new(SimulatedClock::new(wall_start));
    let expected_token = SeededRandom::new(42).next_u64();
    let random = Arc::new(SeededRandom::new(42));
    let gate = RevokeGate::new();

    let dir = DirCap::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        gate.token(),
    );

    let env = with_stdio(ProcessEnv::new(), stdout.clone(), stderr);
    let env = with_clocks(env, clock.clone(), clock);
    let env = with_random(env, random);
    let env = mount(env, "/home", dir)
        .unwrap()
        .env_var("MODE", "test")
        .arg("demo")
        .arg("hello");

    let proc = kernel.root_job().create_process("demo", env).unwrap();
    runner.start(&proc, &program).unwrap();

    assert_eq!(proc.wait().await, ExitStatus::Exited(0));

    let out = stdout.text();
    let expected_hex = format!("0x{expected_token:016x}");
    assert!(out.contains("wall = 1700000000s"), "stdout:\n{out}");
    assert!(out.contains(&expected_hex), "stdout:\n{out}");
    assert!(out.contains("MODE"), "stdout:\n{out}");

    let disk_content = std::fs::read_to_string(tmp.path().join("demo.txt")).unwrap();
    assert_eq!(
        disk_content,
        format!("hello from waos4! token={expected_hex}\n")
    );
}

#[tokio::test]
async fn demo_guest_read_only_mount_refuses_write() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let (runner, program) = build_runner_and_demo();

    let tmp = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
    let gate = RevokeGate::new();

    let ro_dir = DirCap::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_ONLY,
        gate.token(),
    );

    let env = with_stdio(ProcessEnv::new(), stdout.clone(), BufferSink::new());
    let env = with_clocks(env, clock.clone(), clock);
    let env = with_random(env, Arc::new(SeededRandom::new(7)));
    let env = mount(env, "/home", ro_dir).unwrap().arg("demo");

    let proc = kernel.root_job().create_process("demo-ro", env).unwrap();
    runner.start(&proc, &program).unwrap();

    assert_eq!(proc.wait().await, ExitStatus::Exited(1));
    assert!(stdout.text().contains("ErrorCode::ReadOnly"));
    assert!(!tmp.path().join("demo.txt").exists());
}

#[tokio::test]
async fn demo_guest_live_revocation_blocks_second_read_without_sleeping() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let (runner, program) = build_runner_and_demo();

    let tmp = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let clock = Arc::new(SimulatedClock::new(UNIX_EPOCH));
    let gate = RevokeGate::new();

    let dir = DirCap::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        gate.token(),
    );

    let env = with_stdio(ProcessEnv::new(), stdout.clone(), BufferSink::new());
    let env = with_clocks(env, clock.clone(), clock.clone());
    let env = with_random(env, Arc::new(SeededRandom::new(9)));
    let env = mount(env, "/home", dir).unwrap().arg("demo").arg("--wait");

    let proc = kernel
        .root_job()
        .create_process("demo-revoke", env)
        .unwrap();
    runner.start(&proc, &program).unwrap();

    // Wait deterministically until the guest enters its 150ms sleep.
    stdout.wait_for_substring("sleeping 150ms").await;

    // Revoke while running, then advance the simulated clock instantaneously.
    gate.revoke();
    clock.advance(Duration::from_millis(150));

    assert_eq!(proc.wait().await, ExitStatus::Exited(1));
    assert!(stdout.text().contains("2nd read blocked"));
}
