//! Pure conversions between `waos-files` types and WASI 0.3 `wasi:filesystem/types`.

use std::time::{SystemTime, UNIX_EPOCH};

use waos_cap_files::{DirRights, FileError, FsHandle, Kind, Metadata, OpenOptions};

use crate::bindings::wasi::clocks::system_clock::Instant;
use crate::bindings::wasi::filesystem::types::{
    DescriptorFlags, DescriptorStat, DescriptorType, ErrorCode, OpenFlags, PathFlags,
};

/// Translates WASI `open-at` flags into capability `OpenOptions` and requested `DirRights`.
///
/// Upstream `wasi-libc` (preview 2/3 `openat.c`) only sets `MUTATE_DIRECTORY` alongside
/// `O_WRONLY`, which POSIX forbids on directories (`EISDIR`). Consequently, standard POSIX
/// routines such as Rust's `std::fs::remove_dir_all` open subdirectories with
/// `O_RDONLY | O_DIRECTORY` (without `MUTATE_DIRECTORY`) before calling `unlinkat`/`rmdir`.
/// To stay compatible with standard WASI guests (matching `wasmtime-wasi`) while keeping
/// `capabilities/files`'s `DirHandle::open` strictly monotonic, we inherit `parent_rights.mutate`
/// here unless the caller explicitly asked for `MUTATE_DIRECTORY` on a read-only parent (which
/// still fails immediately with `ReadOnly`). Regular files are unaffected because
/// `FileRights::write` depends solely on `requested.write`.
pub(crate) fn to_open_request(
    parent_rights: DirRights,
    path_flags: PathFlags,
    open_flags: OpenFlags,
    flags: DescriptorFlags,
) -> (OpenOptions, DirRights) {
    let explicit_mutate = flags.contains(DescriptorFlags::MUTATE_DIRECTORY);
    let rights = DirRights {
        read: flags.contains(DescriptorFlags::READ),
        write: flags.contains(DescriptorFlags::WRITE),
        mutate: explicit_mutate || parent_rights.mutate,
    };
    let options = OpenOptions {
        read: rights.read,
        write: rights.write,
        create: open_flags.contains(OpenFlags::CREATE),
        exclusive: open_flags.contains(OpenFlags::EXCLUSIVE),
        truncate: open_flags.contains(OpenFlags::TRUNCATE),
        directory: open_flags.contains(OpenFlags::DIRECTORY),
        follow_links: path_flags.contains(PathFlags::SYMLINK_FOLLOW),
    };
    (options, rights)
}

pub(crate) fn to_descriptor_flags(node: &FsHandle) -> DescriptorFlags {
    match node {
        FsHandle::Dir(dir) => {
            let r = dir.rights();
            flag(r.read, DescriptorFlags::READ)
                | flag(r.write, DescriptorFlags::WRITE)
                | flag(r.mutate, DescriptorFlags::MUTATE_DIRECTORY)
        }
        FsHandle::File(file) => {
            let r = file.rights();
            flag(r.read, DescriptorFlags::READ) | flag(r.write, DescriptorFlags::WRITE)
        }
    }
}

pub(crate) fn to_error_code(error: FileError) -> ErrorCode {
    match error {
        FileError::NotFound => ErrorCode::NoEntry,
        FileError::Exists => ErrorCode::Exist,
        FileError::NotDirectory => ErrorCode::NotDirectory,
        FileError::IsDirectory => ErrorCode::IsDirectory,
        FileError::NotEmpty => ErrorCode::NotEmpty,
        FileError::AccessDenied | FileError::Revoked => ErrorCode::NotPermitted,
        FileError::Invalid => ErrorCode::Invalid,
        FileError::NameTooLong => ErrorCode::NameTooLong,
        FileError::Loop => ErrorCode::Loop,
        FileError::FileTooLarge => ErrorCode::FileTooLarge,
        FileError::StorageFull => ErrorCode::InsufficientSpace,
        FileError::ReadOnlyFileSystem => ErrorCode::ReadOnly,
        FileError::Busy => ErrorCode::Busy,
        FileError::CrossDevice => ErrorCode::CrossDevice,
        FileError::Unsupported => ErrorCode::Unsupported,
        FileError::Io(reason) => ErrorCode::Other(Some(reason)),
    }
}

pub(crate) fn to_descriptor_type(kind: Kind) -> DescriptorType {
    match kind {
        Kind::Directory => DescriptorType::Directory,
        Kind::File => DescriptorType::RegularFile,
        Kind::Link => DescriptorType::SymbolicLink,
        Kind::Other => DescriptorType::Other(None),
    }
}

pub(crate) fn to_descriptor_stat(metadata: Metadata) -> DescriptorStat {
    DescriptorStat {
        type_: to_descriptor_type(metadata.kind),
        link_count: metadata.links,
        size: metadata.size,
        data_access_timestamp: metadata.accessed.and_then(to_instant),
        data_modification_timestamp: metadata.modified.and_then(to_instant),
        status_change_timestamp: None,
    }
}

fn flag(enabled: bool, bit: DescriptorFlags) -> DescriptorFlags {
    if enabled {
        bit
    } else {
        DescriptorFlags::empty()
    }
}

fn to_instant(time: SystemTime) -> Option<Instant> {
    let since = time.duration_since(UNIX_EPOCH).ok()?;
    Some(Instant {
        seconds: i64::try_from(since.as_secs()).ok()?,
        nanoseconds: since.subsec_nanos(),
    })
}
