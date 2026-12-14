//! Stateless POSIX null-device file capability (`/dev/null`).
//!
//! Reads always return immediate EOF (`Ok(vec![])`), writes/appends/truncates succeed and discard
//! all bytes, and `stat` reports zero size. Holds zero host resources and leaks zero state.

use async_trait::async_trait;

use crate::{File, FileError, Kind, Metadata};

/// Stateless null byte sink / immediate-EOF source (POSIX `/dev/null`).
#[derive(Clone, Copy, Debug, Default)]
pub struct NullFile;

#[async_trait]
impl File for NullFile {
    async fn read(&self, _offset: u64, _length: usize) -> Result<Vec<u8>, FileError> {
        Ok(Vec::new())
    }

    async fn write(&self, _offset: u64, _bytes: Vec<u8>) -> Result<(), FileError> {
        Ok(())
    }

    async fn append(&self, _bytes: Vec<u8>) -> Result<(), FileError> {
        Ok(())
    }

    async fn stat(&self) -> Result<Metadata, FileError> {
        Ok(Metadata {
            kind: Kind::Other,
            size: 0,
            links: 1,
            accessed: None,
            modified: None,
            identity: (0x7761_6f73_6e75, 1), // "waosnu"
        })
    }

    async fn set_size(&self, _size: u64) -> Result<(), FileError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{Directory, Node, OpenOptions, SingleFileDir};

    #[tokio::test]
    async fn null_file_via_single_file_dir_matches_posix_dev_null() {
        let dev = SingleFileDir::from_file("null", Arc::new(NullFile));

        let entries = dev.entries().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "null");
        assert_eq!(entries[0].kind, Kind::Other);

        let Node::File(file) = dev
            .open(
                "null",
                OpenOptions {
                    read: true,
                    write: true,
                    create: true,
                    truncate: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected file node");
        };

        assert!(file.read(0, 64).await.unwrap().is_empty());
        file.write(0, b"discard me".to_vec()).await.unwrap();
        file.append(b"discard more".to_vec()).await.unwrap();
        file.set_size(0).await.unwrap();
        assert_eq!(file.stat().await.unwrap().size, 0);
        assert!(file.read(0, 64).await.unwrap().is_empty());

        // Exclusive create must fail because `/dev/null` already exists.
        assert_eq!(
            dev.open(
                "null",
                OpenOptions {
                    write: true,
                    create: true,
                    exclusive: true,
                    ..Default::default()
                },
            )
            .await
            .err(),
            Some(FileError::Exists)
        );

        // Removing `/dev/null` or creating siblings under `/dev` must be denied.
        assert_eq!(dev.remove_file("null").await, Err(FileError::AccessDenied));
        assert_eq!(
            dev.open(
                "other",
                OpenOptions {
                    write: true,
                    create: true,
                    ..Default::default()
                },
            )
            .await
            .err(),
            Some(FileError::AccessDenied)
        );
    }
}
