use std::sync::Arc;

use waos_kernel::{ExitStatus, HandleError, Kernel, ProcessEnv, RevokeGate};

#[tokio::test]
async fn job_kill_cascades_and_closes_handles() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let parent = kernel.root_job().create_child().unwrap();
    let child = parent.create_child().unwrap();
    let proc = child.create_process("worker").unwrap();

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
async fn process_env_installs_capabilities_into_handle_table() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let proc = kernel.root_job().create_process("demo").unwrap();

    let env = ProcessEnv::new()
        .capability("answer", Arc::new(42u32))
        .arg("demo");
    let startup = env.install(&proc).unwrap();

    let handle = startup.handle("answer").unwrap();
    assert_eq!(*proc.handles().get::<u32>(handle).unwrap(), 42);
    assert_eq!(*startup.get::<u32>(&proc, "answer").unwrap(), 42);

    proc.kill();
    assert_eq!(proc.wait().await, ExitStatus::Killed);
    assert!(startup.get::<u32>(&proc, "answer").is_none());
}
