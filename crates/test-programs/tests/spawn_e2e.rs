//! End-to-end tests for `waos:kernel` spawn:
//! 1. Wasm parent spawns Wasm child with explicit namespace handles.
//! 2. Wasm parent spawns native Rust child via the exact same API and URL scheme.
//! 3. Killing the parent's Job cascades to the spawned child process.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::Notify;
use waos_bridge_waos_kernel::{KernelBridge, WasmExecutable, with_spawner};
use waos_bridge_wasi_cli::{CliBridge, OutputSink, with_stdio};
use waos_bridge_wasi_clocks::{ClocksBridge, with_clocks};
use waos_bridge_wasi_fs::{FilesystemBridge, mount};
use waos_bridge_wasi_random::{RandomBridge, with_random};
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirCap, DirRights, FsNodeCap, HostDirectory, OpenOptions};
use waos_cap_random::{RandomSource, SeededRandom};
use waos_cap_spawn::{LocalSpawner, MapResolver, NativeExecutable, SchemeResolver};
use waos_kernel::{ExitStatus, Kernel, ProcessEnv, RevokeGate};
use waos_runner_wasm::Runner;

struct BufferSink {
    buf: Mutex<Vec<u8>>,
}

impl BufferSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            buf: Mutex::new(Vec::new()),
        })
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.buf.lock().unwrap()).into_owned()
    }
}

#[async_trait]
impl OutputSink for BufferSink {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.buf.lock().unwrap().extend_from_slice(&bytes);
        Ok(())
    }
}

fn build_runner() -> Arc<Runner> {
    Arc::new(
        Runner::builder()
            .interface(KernelBridge)
            .interface(FilesystemBridge)
            .interface(CliBridge)
            .interface(ClocksBridge)
            .interface(RandomBridge)
            .build()
            .unwrap(),
    )
}

#[tokio::test]
async fn wasm_parent_spawns_wasm_child_with_explicit_namespace() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let runner = build_runner();

    let spawner_prog = runner
        .compile(&std::fs::read(waos_test_programs::SPAWNER_GUEST).unwrap())
        .unwrap();
    let demo_prog = runner
        .compile(&std::fs::read(waos_test_programs::DEMO_GUEST).unwrap())
        .unwrap();

    let wasm_map = MapResolver::new().with(
        "demo",
        Arc::new(WasmExecutable::new(runner.clone(), demo_prog)),
    );
    let resolver = Arc::new(SchemeResolver::new().with_scheme("wasm", Arc::new(wasm_map)));
    let spawner = Arc::new(LocalSpawner::new(resolver));

    let tmp = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));
    let expected_token = SeededRandom::new(99).next_u64();
    let gate = RevokeGate::new();

    let dir = DirCap::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        gate.token(),
    );

    let env = with_stdio(ProcessEnv::new(), stdout.clone(), BufferSink::new());
    let env = with_clocks(env, clock.clone(), clock);
    let env = with_random(env, Arc::new(SeededRandom::new(99)));
    let env = with_spawner(env, spawner);
    let env = mount(env, "/home", dir)
        .unwrap()
        .arg("spawner")
        .arg("wasm://demo");

    let parent = kernel.root_job().create_process("parent", env).unwrap();
    runner.start(&parent, &spawner_prog).unwrap();

    assert_eq!(parent.wait().await, ExitStatus::Exited(0));

    let expected_hex = format!("0x{expected_token:016x}");
    assert!(stdout.text().contains(&expected_hex));
    assert!(stdout.text().contains("SPAWNED_BY"));
    let disk = std::fs::read_to_string(tmp.path().join("demo.txt")).unwrap();
    assert_eq!(disk, format!("hello from waos4! token={expected_hex}\n"));
}

#[tokio::test]
async fn wasm_parent_spawns_native_rust_child_via_builtin_scheme() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let runner = build_runner();
    let spawner_prog = runner
        .compile(&std::fs::read(waos_test_programs::SPAWNER_GUEST).unwrap())
        .unwrap();

    // Native Rust child: uses the exact same Process + Namespace as a Wasm child!
    let native_worker = NativeExecutable::new(|proc| async move {
        // Least privilege check: parent did NOT forward `/svc/kernel.spawner`.
        assert!(proc.namespace().handle("/svc/kernel.spawner").is_none());

        let node = proc.namespace().get::<FsNodeCap>("/fs/home").unwrap();
        let create = OpenOptions {
            read: true,
            write: true,
            create: true,
            ..Default::default()
        };
        let FsNodeCap::File(f) = node
            .as_dir()
            .unwrap()
            .open("from-native.txt", create, DirRights::READ_WRITE)
            .await
            .unwrap()
        else {
            panic!("expected file");
        };
        f.write(0, b"written by native rust child".to_vec())
            .await
            .unwrap();

        let out = proc
            .namespace()
            .get::<dyn OutputSink>("/svc/cli.stdout")
            .unwrap();
        out.write_chunk(b"native child ok\n".to_vec())
            .await
            .unwrap();
        Ok(0)
    });

    let builtin_map = MapResolver::new().with("worker", Arc::new(native_worker));
    let resolver = Arc::new(SchemeResolver::new().with_scheme("builtin", Arc::new(builtin_map)));
    let spawner = Arc::new(LocalSpawner::new(resolver));

    let tmp = tempfile::tempdir().unwrap();
    let stdout = BufferSink::new();
    let gate = RevokeGate::new();
    let dir = DirCap::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        gate.token(),
    );

    let env = with_stdio(ProcessEnv::new(), stdout.clone(), BufferSink::new());
    let env = with_spawner(env, spawner);
    let env = mount(env, "/home", dir)
        .unwrap()
        .arg("spawner")
        .arg("builtin://worker");

    let parent = kernel.root_job().create_process("parent", env).unwrap();
    runner.start(&parent, &spawner_prog).unwrap();

    assert_eq!(parent.wait().await, ExitStatus::Exited(0));
    assert_eq!(stdout.text(), "native child ok\n");
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("from-native.txt")).unwrap(),
        "written by native rust child"
    );
}

#[tokio::test]
async fn killing_parent_job_cascades_to_spawned_child() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let runner = build_runner();
    let spawner_prog = runner
        .compile(&std::fs::read(waos_test_programs::SPAWNER_GUEST).unwrap())
        .unwrap();

    let child_started = Arc::new(Notify::new());
    let child_proc_slot = Arc::new(Mutex::new(None));

    let started_flag = child_started.clone();
    let slot_clone = child_proc_slot.clone();
    let sleeper = NativeExecutable::new(move |proc| {
        let started_flag = started_flag.clone();
        let slot_clone = slot_clone.clone();
        async move {
            *slot_clone.lock().unwrap() = Some(proc);
            started_flag.notify_one();
            std::future::pending::<Result<i64, String>>().await
        }
    });

    let builtin_map = MapResolver::new().with("hang", Arc::new(sleeper));
    let resolver = Arc::new(SchemeResolver::new().with_scheme("builtin", Arc::new(builtin_map)));
    let spawner = Arc::new(LocalSpawner::new(resolver));

    let parent_job = kernel.root_job().create_child().unwrap();
    let env = with_spawner(ProcessEnv::new(), spawner)
        .arg("spawner")
        .arg("builtin://hang");
    let parent = parent_job.create_process("parent", env).unwrap();
    runner.start(&parent, &spawner_prog).unwrap();

    // Wait until the spawned child is running, then kill parent_job.
    child_started.notified().await;
    let child_proc = child_proc_slot.lock().unwrap().clone().unwrap();

    parent_job.kill();

    assert_eq!(parent.wait().await, ExitStatus::Killed);
    assert_eq!(child_proc.wait().await, ExitStatus::Killed);
}
