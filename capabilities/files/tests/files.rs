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
    let ro = rw.restrict(DirRights::READ_ONLY);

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

#[tokio::test]
async fn read_link_follows_posix_and_wasi_conventions() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("regular.txt"), b"hi").unwrap();
    std::fs::create_dir(tmp.path().join("subdir")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("regular.txt", tmp.path().join("rel-link")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", tmp.path().join("abs-link")).unwrap();
    }

    let root = DirHandle::new(
        Arc::new(HostDirectory::open(tmp.path()).unwrap()),
        DirRights::READ_ONLY,
        RevokeToken::never(),
    );

    // Non-symlinks must return Invalid (EINVAL) so wasi-libc realpath() / std::fs::canonicalize works.
    assert_eq!(root.read_link("regular.txt").await, Err(FileError::Invalid));
    assert_eq!(root.read_link("subdir").await, Err(FileError::Invalid));
    assert_eq!(
        root.read_link("missing.txt").await,
        Err(FileError::NotFound)
    );

    #[cfg(unix)]
    {
        assert_eq!(
            root.read_link("rel-link").await,
            Ok("regular.txt".to_owned())
        );
        // WASI readlink-at forbids exposing absolute/rooted host paths.
        assert_eq!(
            root.read_link("abs-link").await,
            Err(FileError::AccessDenied)
        );
    }
}
