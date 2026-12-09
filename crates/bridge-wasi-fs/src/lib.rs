//! Standalone WASI 0.3 filesystem bridge.
//!
//! Key architectural differences from waos3:
//! 1. Lives in its own crate (zero coupling in `waos-runner-wasm`), using Wasmtime's `HasData`
//!    projection (`FsHost` -> `FsView<'_>`) to satisfy Rust's orphan rule cleanly.
//! 2. Resource representation is `Arc<FsNodeCap>` directly—no private `Descriptor` wrapper and
//!    no hardcoded `ALL_RIGHTS`. Rights and live revocation live in `waos-files`.

mod streams;

use std::iter;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;
use waos_files::{DirCap, DirRights, FileCap, FileError, FsNodeCap, Kind, Metadata, OpenOptions};
use waos_runner_wasm::{HostContext, Interface};
use wasmtime::component::{
    Access, Accessor, FutureReader, HasData, Lift, Linker, Lower, Resource, StreamReader,
};

use streams::{EntriesReader, FileReader, FileWriter, Placement};

/// Canonical resource representation shared directly with `HandleTable`.
pub type DescriptorObject = Arc<FsNodeCap>;

/// `HasData` marker projecting `&mut HostContext` into `FsView<'_>`.
pub struct FsHost;

impl HasData for FsHost {
    type Data<'a> = FsView<'a>;
}

/// Local view over `HostContext` so all Wasmtime `bindgen!` traits can be implemented in this crate.
pub struct FsView<'a>(pub &'a mut HostContext);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:host;
            world host {
                import wasi:filesystem/types@0.3.0;
                import wasi:filesystem/preopens@0.3.0;
            }
        ",
        path: ["wit/wasi-clocks", "wit/wasi-filesystem"],
        imports: {
            "wasi:filesystem/types.[method]descriptor.read-via-stream": store | trappable,
            "wasi:filesystem/types.[method]descriptor.write-via-stream": store | trappable,
            "wasi:filesystem/types.[method]descriptor.append-via-stream": store | trappable,
            "wasi:filesystem/types.[method]descriptor.read-directory": store | trappable,
            default: trappable,
        },
        with: { "wasi:filesystem/types.descriptor": super::DescriptorObject },
    });
}

use bindings::wasi::clocks::system_clock::Instant;
use bindings::wasi::filesystem::{preopens, types};
use types::{
    Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry, ErrorCode, Filesize,
    MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
};

/// Pluggable WASI 0.3 filesystem interface for `waos-runner-wasm::RunnerBuilder`.
pub struct FilesystemBridge;

impl Interface for FilesystemBridge {
    fn add_to_linker(&self, linker: &mut Linker<HostContext>) -> wasmtime::Result<()> {
        types::add_to_linker::<HostContext, FsHost>(linker, |ctx| FsView(ctx))?;
        preopens::add_to_linker::<HostContext, FsHost>(linker, |ctx| FsView(ctx))
    }
}

impl preopens::Host for FsView<'_> {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<DescriptorObject>, String)>> {
        let mut preopened = Vec::new();
        for (path, node) in self.0.mounts_of::<FsNodeCap>() {
            if matches!(node.as_ref(), FsNodeCap::Dir(_)) {
                preopened.push((self.0.add(node)?, path));
            }
        }
        Ok(preopened)
    }
}

impl types::Host for FsView<'_> {}

impl types::HostDescriptor for FsView<'_> {
    fn drop(&mut self, descriptor: Resource<DescriptorObject>) -> wasmtime::Result<()> {
        self.0.close(descriptor)?;
        Ok(())
    }
}

type FilesystemResult<T> = wasmtime::Result<Result<T, ErrorCode>>;

impl<T: Send + 'static> types::HostDescriptorWithStore<T> for FsHost {
    fn read_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        offset: Filesize,
    ) -> wasmtime::Result<(StreamReader<u8>, FutureReader<Result<(), ErrorCode>>)> {
        let node = program.get().0.object(&descriptor)?;
        let file = readable_file(&node);
        let (ending, ended) = oneshot::channel();
        let stream = match file {
            Ok(file) => StreamReader::new(&mut program, FileReader::new(file, offset, ending))?,
            Err(refused) => refused_stream(&mut program, ending, refused)?,
        };
        Ok((stream, settled_by(&mut program, ended)?))
    }

    fn write_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        data: StreamReader<u8>,
        offset: Filesize,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        let node = program.get().0.object(&descriptor)?;
        let file = writable_file(&node);
        write_stream(&mut program, file, data, Placement::At(offset))
    }

    fn append_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        let node = program.get().0.object(&descriptor)?;
        let file = writable_file(&node);
        write_stream(&mut program, file, data, Placement::End)
    }

    fn read_directory(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> wasmtime::Result<(
        StreamReader<DirectoryEntry>,
        FutureReader<Result<(), ErrorCode>>,
    )> {
        let node = program.get().0.object(&descriptor)?;
        let dir = readable_dir(&node);
        let (ending, ended) = oneshot::channel();
        let stream = match dir {
            Ok(dir) => StreamReader::new(&mut program, EntriesReader::new(dir, ending))?,
            Err(refused) => refused_stream(&mut program, ending, refused)?,
        };
        Ok((stream, settled_by(&mut program, ended)?))
    }

    async fn advise(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: Filesize,
        _: Filesize,
        _: Advice,
    ) -> FilesystemResult<()> {
        Ok(Ok(()))
    }

    async fn sync_data(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FilesystemResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_ref() {
            FsNodeCap::File(f) => f.sync().await.map_err(error_code),
            FsNodeCap::Dir(_) => Ok(()),
        })
    }

    async fn get_flags(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FilesystemResult<DescriptorFlags> {
        let node = node_of(program, &descriptor)?;
        let flags = match node.as_ref() {
            FsNodeCap::Dir(dir) => {
                let r = dir.rights();
                flag(r.read, DescriptorFlags::READ)
                    | flag(r.write, DescriptorFlags::WRITE)
                    | flag(r.mutate, DescriptorFlags::MUTATE_DIRECTORY)
            }
            FsNodeCap::File(file) => {
                let r = file.rights();
                flag(r.read, DescriptorFlags::READ) | flag(r.write, DescriptorFlags::WRITE)
            }
        };
        Ok(Ok(flags))
    }

    async fn get_type(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FilesystemResult<DescriptorType> {
        let node = node_of(program, &descriptor)?;
        Ok(Ok(match node.as_ref() {
            FsNodeCap::Dir(_) => DescriptorType::Directory,
            FsNodeCap::File(_) => DescriptorType::RegularFile,
        }))
    }

    async fn set_size(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        size: Filesize,
    ) -> FilesystemResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_file() {
            Ok(file) => file.set_size(size).await.map_err(error_code),
            Err(err) => Err(error_code(err)),
        })
    }

    async fn set_times(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: NewTimestamp,
        _: NewTimestamp,
    ) -> FilesystemResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn sync(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FilesystemResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_ref() {
            FsNodeCap::File(f) => f.sync().await.map_err(error_code),
            FsNodeCap::Dir(_) => Ok(()),
        })
    }

    async fn create_directory_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FilesystemResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.create_directory(&path).await.map_err(error_code),
            Err(err) => Err(error_code(err)),
        })
    }

    async fn stat(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FilesystemResult<DescriptorStat> {
        let node = node_of(program, &descriptor)?;
        Ok(node.stat().await.map(descriptor_stat).map_err(error_code))
    }

    async fn stat_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path_flags: PathFlags,
        path: String,
    ) -> FilesystemResult<DescriptorStat> {
        let node = node_of(program, &descriptor)?;
        let follow = path_flags.contains(PathFlags::SYMLINK_FOLLOW);
        Ok(match node.as_dir() {
            Ok(dir) => dir
                .stat(&path, follow)
                .await
                .map(descriptor_stat)
                .map_err(error_code),
            Err(err) => Err(error_code(err)),
        })
    }

    async fn set_times_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: PathFlags,
        _: String,
        _: NewTimestamp,
        _: NewTimestamp,
    ) -> FilesystemResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn link_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: PathFlags,
        _: String,
        _: Resource<DescriptorObject>,
        _: String,
    ) -> FilesystemResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn open_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path_flags: PathFlags,
        path: String,
        open_flags: OpenFlags,
        flags: DescriptorFlags,
    ) -> FilesystemResult<Resource<DescriptorObject>> {
        let parent = node_of(program, &descriptor)?;
        let dir = match parent.as_dir() {
            Ok(dir) => dir,
            Err(err) => return Ok(Err(error_code(err))),
        };
        let requested = DirRights {
            read: flags.contains(DescriptorFlags::READ),
            write: flags.contains(DescriptorFlags::WRITE),
            mutate: flags.contains(DescriptorFlags::MUTATE_DIRECTORY),
        };
        let options = OpenOptions {
            read: requested.read,
            write: requested.write,
            create: open_flags.contains(OpenFlags::CREATE),
            exclusive: open_flags.contains(OpenFlags::EXCLUSIVE),
            truncate: open_flags.contains(OpenFlags::TRUNCATE),
            directory: open_flags.contains(OpenFlags::DIRECTORY),
            follow_links: path_flags.contains(PathFlags::SYMLINK_FOLLOW),
        };
        let opened = match dir.open(&path, options, requested).await {
            Ok(node) => Arc::new(node),
            Err(err) => return Ok(Err(error_code(err))),
        };
        Ok(Ok(program.with(|mut access| access.get().0.add(opened))?))
    }

    async fn readlink_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: String,
    ) -> FilesystemResult<String> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn remove_directory_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FilesystemResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.remove_directory(&path).await.map_err(error_code),
            Err(err) => Err(error_code(err)),
        })
    }

    async fn rename_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        from: String,
        to_descriptor: Resource<DescriptorObject>,
        to: String,
    ) -> FilesystemResult<()> {
        let from_node = node_of(program, &descriptor)?;
        let to_node = node_of(program, &to_descriptor)?;
        Ok(match (from_node.as_dir(), to_node.as_dir()) {
            (Ok(from_dir), Ok(to_dir)) => from_dir
                .rename_to(&from, to_dir, &to)
                .await
                .map_err(error_code),
            (Err(err), _) | (_, Err(err)) => Err(error_code(err)),
        })
    }

    async fn symlink_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: String,
        _: String,
    ) -> FilesystemResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn unlink_file_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FilesystemResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.remove_file(&path).await.map_err(error_code),
            Err(err) => Err(error_code(err)),
        })
    }

    async fn is_same_object(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        other: Resource<DescriptorObject>,
    ) -> wasmtime::Result<bool> {
        let first = node_of(program, &descriptor)?.stat().await;
        let second = node_of(program, &other)?.stat().await;
        Ok(matches!((first, second), (Ok(a), Ok(b)) if a.identity == b.identity))
    }

    async fn metadata_hash(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
    ) -> FilesystemResult<MetadataHashValue> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn metadata_hash_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: PathFlags,
        _: String,
    ) -> FilesystemResult<MetadataHashValue> {
        Ok(Err(ErrorCode::Unsupported))
    }
}

fn node_of<T: Send + 'static>(
    program: &Accessor<T, FsHost>,
    descriptor: &Resource<DescriptorObject>,
) -> wasmtime::Result<Arc<FsNodeCap>> {
    Ok(program.with(|mut access| access.get().0.object(descriptor))?)
}

fn readable_file(node: &FsNodeCap) -> Result<FileCap, ErrorCode> {
    let file = node.as_file().map_err(error_code)?;
    if !file.rights().read {
        return Err(ErrorCode::BadDescriptor);
    }
    Ok(file.clone())
}

fn writable_file(node: &FsNodeCap) -> Result<FileCap, ErrorCode> {
    let file = node.as_file().map_err(error_code)?;
    if !file.rights().write {
        return Err(ErrorCode::BadDescriptor);
    }
    Ok(file.clone())
}

fn readable_dir(node: &FsNodeCap) -> Result<DirCap, ErrorCode> {
    let dir = node.as_dir().map_err(error_code)?;
    if !dir.rights().read {
        return Err(ErrorCode::BadDescriptor);
    }
    Ok(dir.clone())
}

fn flag(enabled: bool, bit: DescriptorFlags) -> DescriptorFlags {
    if enabled {
        bit
    } else {
        DescriptorFlags::empty()
    }
}

fn write_stream<T: Send + 'static>(
    program: &mut Access<'_, T, FsHost>,
    file: Result<FileCap, ErrorCode>,
    mut data: StreamReader<u8>,
    placement: Placement,
) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
    let (ending, ended) = oneshot::channel();
    match file {
        Ok(file) => data.pipe(&mut *program, FileWriter::new(file, placement, ending))?,
        Err(refused) => {
            data.close(&mut *program)?;
            let _ = ending.send(Err(refused));
        }
    }
    settled_by(program, ended)
}

fn refused_stream<T: Send + 'static, Item: Lower + Lift + Send + Sync + 'static>(
    program: &mut Access<'_, T, FsHost>,
    ending: oneshot::Sender<Result<(), ErrorCode>>,
    refused: ErrorCode,
) -> wasmtime::Result<StreamReader<Item>> {
    let _ = ending.send(Err(refused));
    StreamReader::new(program, iter::empty())
}

fn settled_by<T: Send + 'static>(
    program: &mut Access<'_, T, FsHost>,
    ended: oneshot::Receiver<Result<(), ErrorCode>>,
) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
    FutureReader::new(program, async move {
        wasmtime::error::Ok(ended.await.unwrap_or(Ok(())))
    })
}

fn error_code(error: FileError) -> ErrorCode {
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
        FileError::Io(reason) => ErrorCode::Other(Some(reason)),
    }
}

fn descriptor_type(kind: Kind) -> DescriptorType {
    match kind {
        Kind::Directory => DescriptorType::Directory,
        Kind::File => DescriptorType::RegularFile,
        Kind::Link => DescriptorType::SymbolicLink,
        Kind::Other => DescriptorType::Other(None),
    }
}

fn descriptor_stat(metadata: Metadata) -> DescriptorStat {
    DescriptorStat {
        type_: descriptor_type(metadata.kind),
        link_count: metadata.links,
        size: metadata.size,
        data_access_timestamp: metadata.accessed.and_then(instant),
        data_modification_timestamp: metadata.modified.and_then(instant),
        status_change_timestamp: None,
    }
}

fn instant(time: SystemTime) -> Option<Instant> {
    let since = time.duration_since(UNIX_EPOCH).ok()?;
    Some(Instant {
        seconds: i64::try_from(since.as_secs()).ok()?,
        nanoseconds: since.subsec_nanos(),
    })
}
