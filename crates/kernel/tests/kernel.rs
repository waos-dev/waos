use std::sync::Arc;

use waos_kernel::{ExitStatus, HandleError, Kernel, ProcessEnv, RevokeGate};

#[tokio::test]
async fn job_kill_cascades_and_closes_handles() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let parent = kernel.root_job().create_child().unwrap();
    let child = parent.create_child().unwrap();
    let proc = child.create_process("worker", ProcessEnv::new()).unwrap();

    let h = proc.handles().add(Arc::new(42u32)).unwrap();
    assert_eq!(*proc.handles().get::<u32>(h).unwrap(), 42);

    proc.start(std::future::pending()).unwrap();
    parent.kill();

    assert_eq!(proc.wait().await, ExitStatus::Killed);
    assert_eq!(
        proc.handles().add(Arc::new(1u32)).err(),
        Some(HandleError::ProcessEnded)
    );
}

#[tokio::test]
async fn hierarchical_revoke_gate_cascades() {
    let app_gate = RevokeGate::new();
    let mount_a = app_gate.child();
    let mount_b = app_gate.child();

    let tok_a = mount_a.token();
    let tok_b = mount_b.token();
    assert!(!tok_a.is_revoked());
    assert!(!tok_b.is_revoked());

    mount_a.revoke();
    assert!(tok_a.is_revoked());
    assert!(!tok_b.is_revoked());

    app_gate.revoke();
    assert!(tok_b.is_revoked());
}

#[tokio::test]
async fn process_owns_startup_capabilities_in_handle_table() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let env = ProcessEnv::new()
        .capability("answer", Arc::new(42u32))
        .arg("demo")
        .env_var("K", "V");
    let proc = kernel.root_job().create_process("demo", env).unwrap();

    let handle = proc.capability_handle("answer").unwrap();
    assert_eq!(*proc.handles().get::<u32>(handle).unwrap(), 42);
    assert_eq!(*proc.capability::<u32>("answer").unwrap(), 42);
    assert_eq!(proc.args(), &["demo"]);
    assert_eq!(proc.env_vars(), &[("K".to_owned(), "V".to_owned())]);

    proc.kill();
    assert_eq!(proc.wait().await, ExitStatus::Killed);
    assert!(proc.capability::<u32>("answer").is_none());
}
