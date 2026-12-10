use std::sync::Arc;

use waos_kernel::{
    ExitStatus, HandleError, JobError, JobRights, Kernel, ProcessEnv, ProcessRights, RevokeGate,
    StartError,
};

#[tokio::test]
async fn job_kill_cascades_and_closes_handles() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let parent = kernel.root_job().create_child().unwrap();
    let child = parent.create_child().unwrap();
    let proc = child.create_process("worker", ProcessEnv::new()).unwrap();

    let h = proc.handles().add(Arc::new(42u32)).unwrap();
    assert_eq!(*proc.handles().get::<u32>(h).unwrap(), 42);

    proc.start(std::future::pending()).unwrap();
    parent.kill().unwrap();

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
async fn process_namespace_isolates_paths_and_prefixes() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let env = ProcessEnv::new()
        .bind("/fs/home", Arc::new(1u32))
        .bind("/fs/pkg", Arc::new(2u32))
        .bind("/svc/private_dir", Arc::new(3u32))
        .arg("demo")
        .env_var("K", "V");
    let proc = kernel.root_job().create_process("demo", env).unwrap();

    // Exact path lookup
    let handle = proc.namespace().handle("/svc/private_dir").unwrap();
    assert_eq!(*proc.handles().get::<u32>(handle).unwrap(), 3);
    assert_eq!(*proc.namespace().get::<u32>("/svc/private_dir").unwrap(), 3);

    // Prefix lookup under `/fs` never leaks `/svc/private_dir` even with the same type `u32`
    let fs_entries: Vec<(String, u32)> = proc
        .namespace()
        .entries_under::<u32>("/fs")
        .into_iter()
        .map(|(p, v)| (p, *v))
        .collect();
    assert_eq!(
        fs_entries,
        vec![("/home".to_owned(), 1), ("/pkg".to_owned(), 2)]
    );

    assert_eq!(proc.args(), &["demo"]);
    assert_eq!(proc.env_vars(), &[("K".to_owned(), "V".to_owned())]);

    proc.kill().unwrap();
    assert_eq!(proc.wait().await, ExitStatus::Killed);
    assert!(proc.namespace().get::<u32>("/svc/private_dir").is_none());
}

#[tokio::test]
async fn pipe_streams_partial_chunks_and_signals_eof_on_writer_drop() {
    use waos_kernel::{ByteReader, ByteWriter, pipe};

    let (writer, reader) = pipe(4);
    writer.write_chunk(b"hello world".to_vec()).await.unwrap();
    drop(writer);

    assert_eq!(reader.read_chunk(5).await.unwrap(), b"hello");
    assert_eq!(reader.read_chunk(16).await.unwrap(), b" world");
    assert_eq!(reader.read_chunk(16).await.unwrap(), b"");
}

#[tokio::test]
async fn job_inspect_revision_and_monotonic_revocation() {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let root = kernel.root_job();
    assert_eq!(root.id().raw(), 1);

    let (inspector, gate) = root.restrict_revocable(JobRights::INSPECT);

    // Read-only inspector cannot mutate or kill.
    assert_eq!(inspector.kill(), Err(JobError::AccessDenied));
    assert_eq!(inspector.create_child().err(), Some(JobError::AccessDenied));
    assert_eq!(
        inspector.create_process("nope", ProcessEnv::new()).err(),
        Some(JobError::AccessDenied)
    );

    // Capture revision before mutating, then observe change on child job creation.
    let rev0 = inspector.revision().unwrap();
    let child_job = root.create_child().unwrap();
    assert_eq!(child_job.id().raw(), 2);
    let rev1 = inspector.wait_change(rev0).await.unwrap();
    assert!(rev1 > rev0);

    let listed_children = inspector.children().unwrap();
    assert_eq!(listed_children.len(), 1);
    assert_eq!(listed_children[0].id(), child_job.id());
    assert_eq!(listed_children[0].rights(), JobRights::INSPECT);
    assert_eq!(listed_children[0].kill(), Err(JobError::AccessDenied));

    // Observe process creation & exit via child job revision.
    let child_rev0 = listed_children[0].revision().unwrap();
    let proc = child_job
        .create_process("worker", ProcessEnv::new())
        .unwrap();
    assert_eq!(proc.id().raw(), 1);
    let child_rev1 = listed_children[0].wait_change(child_rev0).await.unwrap();
    assert!(child_rev1 > child_rev0);

    let listed_procs = listed_children[0].processes().unwrap();
    assert_eq!(listed_procs.len(), 1);
    assert_eq!(listed_procs[0].id(), proc.id());
    assert_eq!(listed_procs[0].rights(), ProcessRights::INSPECT);
    assert!(listed_procs[0].is_alive());
    // Privilege escalation guards on inspected ProcessHandle.
    assert_eq!(listed_procs[0].kill(), Err(JobError::AccessDenied));
    assert_eq!(
        listed_procs[0].start(async { Ok(0) }),
        Err(StartError::AccessDenied)
    );
    assert_eq!(listed_procs[0].job().kill(), Err(JobError::AccessDenied));

    // Process exit bumps child job revision and prunes it from `processes()`.
    proc.start(async { Ok(7) }).unwrap();
    assert_eq!(proc.wait().await, ExitStatus::Exited(7));
    assert!(!proc.is_alive());
    assert_eq!(proc.status(), Some(ExitStatus::Exited(7)));
    let child_rev2 = listed_children[0].wait_change(child_rev1).await.unwrap();
    assert!(child_rev2 > child_rev1);
    assert!(child_job.processes().unwrap().is_empty());

    // Killing child_job bumps its revision and removes it from parent's `children()`.
    child_job.kill().unwrap();
    let child_rev3 = listed_children[0].wait_change(child_rev2).await.unwrap();
    assert!(child_rev3 > child_rev2);
    assert!(inspector.children().unwrap().is_empty());

    // Monotonic revocation: a child gate derived from `inspector` is ALSO revoked when `gate` fires,
    // and a parked `wait_change` wakes up immediately with `Err(JobError::Revoked)`.
    let (sub_inspector, _sub_gate) = inspector.restrict_revocable(JobRights::INSPECT);
    let cur = sub_inspector.revision().unwrap();
    let waiter = tokio::spawn(async move { sub_inspector.wait_change(cur).await });
    tokio::task::yield_now().await;
    gate.revoke();

    assert_eq!(waiter.await.unwrap(), Err(JobError::Revoked));
    assert_eq!(inspector.children().err(), Some(JobError::Revoked));
    assert_eq!(inspector.processes().err(), Some(JobError::Revoked));
    assert_eq!(inspector.revision().err(), Some(JobError::Revoked));
}
