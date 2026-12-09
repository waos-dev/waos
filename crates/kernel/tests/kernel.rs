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

    proc.kill();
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
