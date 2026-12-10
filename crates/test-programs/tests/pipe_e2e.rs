//! End-to-end test for kernel pipes + attenuated read-only descriptor delegation across `spawn`.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use waos_bridge_waos_kernel::{WasmExecutable, with_spawner};
use waos_bridge_wasi_cli::{EmptyStdin, with_stdio};
use waos_bridge_wasi_clocks::with_clocks;
use waos_bridge_wasi_fs::mount;
use waos_bridge_wasi_random::with_random;
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirHandle, DirRights, HostDirectory};
use waos_cap_random::SeededRandom;
use waos_cap_spawn::{InMemoryResolver, LocalSpawner, SchemeResolver};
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
async fn wasm_parent_captures_child_stdout_via_pipe_and_attenuates_subdir_to_ro() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let runner = Arc::new(waos_boot::wasm_runner().unwrap());

    let parent_prog = runner
        .compile(&std::fs::read(waos_test_programs::PIPE_PARENT_GUEST).unwrap())
        .unwrap();
    let demo_prog = runner
        .compile(&std::fs::read(waos_test_programs::DEMO_GUEST).unwrap())
        .unwrap();

    let wasm_map = InMemoryResolver::new().with(
        "demo",
        Arc::new(WasmExecutable::new(runner.clone(), demo_prog)),
    );
    let resolver = Arc::new(SchemeResolver::new().with_scheme("wasm", Arc::new(wasm_map)));
    let spawner = Arc::new(LocalSpawner::new(resolver));

    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("sub")).unwrap();

    let parent_stdout = BufferSink::new();
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));
    let gate = RevokeGate::new();

    // Parent itself has READ_WRITE `/home`, and attenuates `/home/sub` to READ_ONLY for the child.
    let home = DirHandle::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        gate.token(),
    );

    let env = with_stdio(
        ProcessEnv::new(),
        Arc::new(EmptyStdin),
        parent_stdout.clone(),
        BufferSink::new(),
    );
    let env = with_clocks(env, clock.clone(), clock);
    let env = with_random(env, Arc::new(SeededRandom::new(123)));
    let env = with_spawner(env, spawner);
    let env = mount(env, "/home", home).unwrap().arg("pipe-parent");

    let parent = kernel
        .root_job()
        .create_process("pipe-parent", env)
        .unwrap();
    runner.start(&parent, &parent_prog).unwrap();

    assert_eq!(parent.wait().await, ExitStatus::Exited(0));
    let out = parent_stdout.text();
    assert!(out.contains("ErrorCode::ReadOnly"), "captured:\n{out}");
    assert!(!tmp.path().join("sub/demo.txt").exists());
}
