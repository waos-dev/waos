use std::sync::Arc;

use waos_files::{DirRights, HostDirectory};
use waos_runtime::{AppSpec, Runtime};

#[tokio::test]
async fn runtime_initializes_with_decoupled_wasi_fs_bridge() {
    let runtime = Runtime::new(tokio::runtime::Handle::current()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let host_dir = Arc::new(HostDirectory::open(tmp.path()).unwrap());

    // Verify AppSpec accepts independent read-only and read-write mounts cleanly.
    let spec = AppSpec::new("demo")
        .mount("/pkg", host_dir.clone(), DirRights::READ_ONLY)
        .mount("/data", host_dir, DirRights::READ_WRITE)
        .arg("--verbose")
        .env_var("LANG", "en_US.UTF-8");

    assert_eq!(spec.mounts.len(), 2);
    assert!(spec.mounts[0].rights == DirRights::READ_ONLY);
    assert!(spec.mounts[1].rights == DirRights::READ_WRITE);
    let _ = runtime.kernel().root_job();
}
