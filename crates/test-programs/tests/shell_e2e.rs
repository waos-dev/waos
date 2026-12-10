//! End-to-end test running `pkg://sh` with `pkg://coreutils` (`#echo`, `#cat`, `#ls`)
//! through `waos_boot::System`:
//! - `sh` starts with zero privileges and dynamically requests `"packages.read"` and `"process.spawn"`.
//! - `pkgs` lists installed packages and components.
//! - Multi-stage pipelines (`echo ... | cat | cat`) connect child processes via kernel `pipe()`.
//! - `ls /home` and `cat /home/hello.txt` exercise least-privilege `/fs/home` forwarding.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_clocks::SimulatedClock;
use waos_cap_files::{DirHandle, DirRights, HostDirectory};
use waos_cap_packages::DirPackageStore;
use waos_cap_permissions::AlwaysAllow;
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

fn setup_shell_packages() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();

    // pkg://sh
    let sh_pkg = root.path().join("sh");
    std::fs::create_dir_all(sh_pkg.join("bin")).unwrap();
    std::fs::copy(waos_test_programs::SH_GUEST, sh_pkg.join("bin/sh.wasm")).unwrap();
    std::fs::write(
        sh_pkg.join("manifest.toml"),
        r#"
id = "sh"
name = "WaOS Shell"
default = "main"

[components.main]
entry = "bin/sh.wasm"
presentation = "terminal"
"#,
    )
    .unwrap();

    // pkg://coreutils (#echo, #cat, #ls)
    let core_pkg = root.path().join("coreutils");
    std::fs::create_dir_all(core_pkg.join("bin")).unwrap();
    std::fs::copy(
        waos_test_programs::COREUTILS_GUEST,
        core_pkg.join("bin/coreutils.wasm"),
    )
    .unwrap();
    std::fs::write(
        core_pkg.join("manifest.toml"),
        r#"
id = "coreutils"
name = "WaOS Coreutils"

[components.echo]
entry = "bin/coreutils.wasm"
presentation = "terminal"

[components.cat]
entry = "bin/coreutils.wasm"
presentation = "terminal"

[components.ls]
entry = "bin/coreutils.wasm"
presentation = "terminal"
"#,
    )
    .unwrap();

    root
}

#[tokio::test]
async fn interactive_shell_discovers_packages_runs_pipelines_and_reads_fs() {
    let pkgs_root = setup_shell_packages();
    let store = Arc::new(DirPackageStore::new(Arc::new(
        HostDirectory::open(pkgs_root.path()).unwrap(),
    )));
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));

    let system = System::builder(tokio::runtime::Handle::current())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(SeededRandom::new(99)))
        .with_packages(store)
        .with_prompter(Arc::new(AlwaysAllow))
        .build()
        .unwrap();

    let work_dir = tempfile::tempdir().unwrap();
    std::fs::write(work_dir.path().join("hello.txt"), "hello from waos fs\n").unwrap();
    let home_gate = RevokeGate::new();
    let home = DirHandle::new(
        Arc::new(HostDirectory::open(work_dir.path()).unwrap()),
        DirRights::READ_ONLY,
        home_gate.token(),
    );

    let (stdin_tx, stdin_rx) = pipe(16);
    let stdout = BufferSink::new();
    let stderr = BufferSink::new();

    let spec = LaunchSpec::new("sh")
        .with_stdio(Stdio::custom(stdin_rx, stdout.clone(), stderr.clone()))
        .with_mount("/home", home)
        .with_arg("--no-prompt");

    let spawned = system.launch("pkg://sh", spec).await.unwrap();

    // Feed a scripted session covering `/bin` auto-mounted by `packages.read`,
    // 2-stage and 3-stage pipes, ls, and cat.
    let script = "\
ls /bin
cat /bin/echo
echo hello pipeline | cat
echo three stages | cat | cat
ls /home
cat /home/hello.txt
exit
";
    stdin_tx
        .write_chunk(script.as_bytes().to_vec())
        .await
        .unwrap();
    drop(stdin_tx);

    let status = spawned.wait().await;
    let out = stdout.text();
    let err = stderr.text();

    assert_eq!(
        status,
        ExitStatus::Exited(0),
        "stdout:\n{out}\nstderr:\n{err}"
    );
    assert!(err.is_empty(), "unexpected stderr:\n{err}");
    assert!(out.contains("echo\n"), "stdout:\n{out}");
    assert!(out.contains("pkg://coreutils#echo\n"), "stdout:\n{out}");
    assert!(out.contains("hello pipeline\n"), "stdout:\n{out}");
    assert!(out.contains("three stages\n"), "stdout:\n{out}");
    assert!(out.contains("hello.txt\n"), "stdout:\n{out}");
    assert!(out.contains("hello from waos fs\n"), "stdout:\n{out}");
}

#[tokio::test]
async fn bin_scheme_launches_installed_command_directly() {
    let pkgs_root = setup_shell_packages();
    let store = Arc::new(DirPackageStore::new(Arc::new(
        HostDirectory::open(pkgs_root.path()).unwrap(),
    )));
    let clock = Arc::new(SimulatedClock::new(
        UNIX_EPOCH + Duration::from_secs(1_700_000_000),
    ));

    let system = System::builder(tokio::runtime::Handle::current())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(SeededRandom::new(99)))
        .with_packages(store)
        .with_prompter(Arc::new(AlwaysAllow))
        .build()
        .unwrap();

    let direct_out = BufferSink::new();
    let direct_spec = LaunchSpec::new("echo")
        .with_stdio(Stdio::with_sinks(direct_out.clone(), BufferSink::new()))
        .with_arg("hello")
        .with_arg("bin");
    let direct = system.launch("bin://echo", direct_spec).await.unwrap();
    assert_eq!(direct.wait().await, ExitStatus::Exited(0));
    assert_eq!(direct_out.text(), "hello bin\n");
}
