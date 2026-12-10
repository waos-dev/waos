use std::sync::Arc;

use waos_cap_files::{DirHandle, DirRights, FileError, FsHandle, HostDirectory, OpenOptions};
use waos_kernel::{RevokeGate, RevokeToken};

#[tokio::test]
async fn live_revocation_cascades_to_opened_files() {
    let tmp = tempfile::tempdir().unwrap();
    let app_gate = RevokeGate::new();
    let mount_gate = app_gate.child();

    let root = DirHandle::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        mount_gate.token(),
    );

    let create = OpenOptions {
        read: true,
        write: true,
        create: true,
        ..Default::default()
    };
    let FsHandle::File(file) = root
        .open("a.txt", create, DirRights::READ_WRITE)
        .await
        .unwrap()
    else {
        panic!("expected file");
    };
    file.write(0, b"hello".to_vec()).await.unwrap();
    assert_eq!(file.read(0, 5).await.unwrap(), b"hello");

    // Revoking the parent app gate immediately invalidates both root and derived file handles.
    app_gate.revoke();
    assert_eq!(file.read(0, 5).await.err(), Some(FileError::Revoked));
    assert_eq!(root.entries().await.err(), Some(FileError::Revoked));
}

#[tokio::test]
async fn read_only_mount_refuses_mutations() {
    let tmp = tempfile::tempdir().unwrap();
    let rw = DirHandle::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        RevokeToken::never(),
    );
    let ro = rw.attenuate(DirRights::READ_ONLY);

    let create = OpenOptions {
        read: true,
        write: true,
        create: true,
        ..Default::default()
    };
    assert_eq!(
        ro.open("blocked.txt", create, DirRights::READ_WRITE)
            .await
            .err(),
        Some(FileError::ReadOnlyFileSystem)
    );
}

#[tokio::test]
async fn cross_subdirectory_rename_succeeds() {
    let tmp = tempfile::tempdir().unwrap();
    let root = DirHandle::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_WRITE,
        RevokeToken::never(),
    );
    root.create_directory("a").await.unwrap();
    root.create_directory("b").await.unwrap();

    let FsHandle::Dir(dir_a) = root
        .open(
            "a",
            OpenOptions {
                directory: true,
                ..Default::default()
            },
            DirRights::READ_WRITE,
        )
        .await
        .unwrap()
    else {
        panic!("expected dir a");
    };
    let FsHandle::Dir(dir_b) = root
        .open(
            "b",
            OpenOptions {
                directory: true,
                ..Default::default()
            },
            DirRights::READ_WRITE,
        )
        .await
        .unwrap()
    else {
        panic!("expected dir b");
    };

    let create = OpenOptions {
        read: true,
        write: true,
        create: true,
        ..Default::default()
    };
    let FsHandle::File(f) = dir_a
        .open("doc.txt", create, DirRights::READ_WRITE)
        .await
        .unwrap()
    else {
        panic!("expected file");
    };
    f.write(0, b"moved".to_vec()).await.unwrap();

    dir_a
        .rename_to("doc.txt", &dir_b, "doc2.txt")
        .await
        .unwrap();
    let FsHandle::File(f2) = dir_b
        .open(
            "doc2.txt",
            OpenOptions {
                read: true,
                ..Default::default()
            },
            DirRights::READ_ONLY,
        )
        .await
        .unwrap()
    else {
        panic!("expected moved file");
    };
    assert_eq!(f2.read(0, 5).await.unwrap(), b"moved");
}
