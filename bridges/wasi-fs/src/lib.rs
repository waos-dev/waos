//! Standalone WASI 0.3 filesystem bridge.
//!
//! Uses Wasmtime's `HasData` projection (`FsHost` -> `FsView<'_>`) so this crate lives
//! independently of `waos-runner-wasm`. Every WASI `descriptor` maps directly to
//! `Arc<FsNodeCap>` in the process's `HandleTable`.

mod convert;
mod streams;

use std::iter;
use std::sync::Arc;

use tokio::sync::oneshot;
use waos_bridge_waos_kernel::HandleRep;
use waos_cap_files::{DirCap, FileCap, FileError, FsNodeCap};
use waos_kernel::{Handle, Process, ProcessEnv};
use waos_runner_wasm::{Interface, ProcessResources};
use wasmtime::component::{
    Access, Accessor, FutureReader, HasData, Lift, Linker, Lower, Resource, StreamReader,
};

use convert::{to_descriptor_flags, to_descriptor_stat, to_error_code, to_open_request};
use streams::{EntriesReader, FileReader, FileWriter, Placement};

pub type DescriptorObject = Arc<FsNodeCap>;

pub struct FsHost;

impl HasData for FsHost {
    type Data<'a> = FsView<'a>;
}

/// Registers a directory capability as a WASI preopened mount at `guest_path` (e.g. `"/home"`).
/// Sole owner of the mount path invariant (must start with `/` and must not reside under `/svc`).
pub fn mount(
    env: ProcessEnv,
    guest_path: impl Into<String>,
    dir: DirCap,
) -> Result<ProcessEnv, String> {
    let guest_path = guest_path.into();
    if !guest_path.starts_with('/') {
        return Err(format!(
            "mount path must start with `/`, got `{guest_path}`"
        ));
    }
    if guest_path == "/svc" || guest_path.starts_with("/svc/") {
        return Err(format!(
            "mount path `{guest_path}` cannot reside under `/svc`"
        ));
    }
    Ok(env.bind(guest_path, Arc::new(FsNodeCap::Dir(dir))))
}

pub struct FsView<'a>(pub &'a mut Process);

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:host;
            world host {
                import wasi:filesystem/types@0.3.0;
                import wasi:filesystem/preopens@0.3.0;
                import waos:fs/handles@0.1.0;
            }
        ",
        path: [
            "wit/wasi-clocks",
            "wit/wasi-filesystem",
            "../waos-kernel/wit/waos-kernel",
            "wit/waos-fs",
        ],
        imports: {
            "wasi:filesystem/types.[method]descriptor.read-via-stream": store | trappable,
            "wasi:filesystem/types.[method]descriptor.write-via-stream": store | trappable,
            "wasi:filesystem/types.[method]descriptor.append-via-stream": store | trappable,
            "wasi:filesystem/types.[method]descriptor.read-directory": store | trappable,
            default: trappable,
        },
        with: {
            "wasi:filesystem/types.descriptor": super::DescriptorObject,
            "waos:kernel/handles.handle": waos_bridge_waos_kernel::HandleRep,
        },
    });
}

use bindings::waos::fs::handles as fs_handles;
use bindings::wasi::filesystem::{preopens, types};
use types::{
    Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry, ErrorCode, Filesize,
    MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
};

pub struct FilesystemBridge;

impl Interface for FilesystemBridge {
    fn add_to_linker(&self, linker: &mut Linker<Process>) -> wasmtime::Result<()> {
        types::add_to_linker::<Process, FsHost>(linker, |proc| FsView(proc))?;
        preopens::add_to_linker::<Process, FsHost>(linker, |proc| FsView(proc))?;
        fs_handles::add_to_linker::<Process, FsHost>(linker, |proc| FsView(proc))
    }
}

impl fs_handles::Host for FsView<'_> {
    fn export_descriptor(
        &mut self,
        descriptor: Resource<DescriptorObject>,
    ) -> wasmtime::Result<Resource<HandleRep>> {
        let obj = self
            .0
            .handles()
            .clone_object(Handle::from_raw(descriptor.rep()))?;
        let dup = self.0.handles().add(obj)?;
        Ok(Resource::new_own(dup.raw()))
    }
}

impl preopens::Host for FsView<'_> {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<DescriptorObject>, String)>> {
        let mut preopened = Vec::new();
        for (guest_path, node) in self.0.namespace().entries_under::<FsNodeCap>("/") {
            if guest_path == "/svc" || guest_path.starts_with("/svc/") {
                continue;
            }
            if matches!(node.as_ref(), FsNodeCap::Dir(_)) {
                preopened.push((self.0.resource_add(node)?, guest_path));
            }
        }
        Ok(preopened)
    }
}

impl types::Host for FsView<'_> {}

impl types::HostDescriptor for FsView<'_> {
    fn drop(&mut self, descriptor: Resource<DescriptorObject>) -> wasmtime::Result<()> {
        self.0.resource_close(descriptor)?;
        Ok(())
    }
}

type FsResult<T> = wasmtime::Result<Result<T, ErrorCode>>;

impl<T: Send + 'static> types::HostDescriptorWithStore<T> for FsHost {
    fn read_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        offset: Filesize,
    ) -> wasmtime::Result<(StreamReader<u8>, FutureReader<Result<(), ErrorCode>>)> {
        let node = program.get().0.resource_get(&descriptor)?;
        let file = readable_file(&node);
        let (ending, ended) = oneshot::channel();
        let stream = match file {
            Ok(file) => StreamReader::new(&mut program, FileReader::new(file, offset, ending))?,
            Err(err) => refused_stream(&mut program, ending, err)?,
        };
        Ok((stream, settled_by(&mut program, ended)?))
    }

    fn write_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        data: StreamReader<u8>,
        offset: Filesize,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        let node = program.get().0.resource_get(&descriptor)?;
        let file = writable_file(&node);
        write_stream(&mut program, file, data, Placement::At(offset))
    }

    fn append_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        let node = program.get().0.resource_get(&descriptor)?;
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
        let node = program.get().0.resource_get(&descriptor)?;
        let dir = readable_dir(&node);
        let (ending, ended) = oneshot::channel();
        let stream = match dir {
            Ok(dir) => StreamReader::new(&mut program, EntriesReader::new(dir, ending))?,
            Err(err) => refused_stream(&mut program, ending, err)?,
        };
        Ok((stream, settled_by(&mut program, ended)?))
    }

    async fn advise(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: Filesize,
        _: Filesize,
        _: Advice,
    ) -> FsResult<()> {
        Ok(Ok(()))
    }

    async fn sync_data(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FsResult<()> {
        sync_node(node_of(program, &descriptor)?).await
    }

    async fn sync(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FsResult<()> {
        sync_node(node_of(program, &descriptor)?).await
    }

    async fn get_flags(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FsResult<DescriptorFlags> {
        let node = node_of(program, &descriptor)?;
        Ok(Ok(to_descriptor_flags(&node)))
    }

    async fn get_type(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FsResult<DescriptorType> {
        let ty = match node_of(program, &descriptor)?.as_ref() {
            FsNodeCap::Dir(_) => DescriptorType::Directory,
            FsNodeCap::File(_) => DescriptorType::RegularFile,
        };
        Ok(Ok(ty))
    }

    async fn set_size(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        size: Filesize,
    ) -> FsResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_file() {
            Ok(file) => file.set_size(size).await.map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
        })
    }

    async fn create_directory_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FsResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.create_directory(&path).await.map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
        })
    }

    async fn stat(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FsResult<DescriptorStat> {
        let node = node_of(program, &descriptor)?;
        Ok(node
            .stat()
            .await
            .map(to_descriptor_stat)
            .map_err(to_error_code))
    }

    async fn stat_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path_flags: PathFlags,
        path: String,
    ) -> FsResult<DescriptorStat> {
        let node = node_of(program, &descriptor)?;
        let follow = path_flags.contains(PathFlags::SYMLINK_FOLLOW);
        Ok(match node.as_dir() {
            Ok(dir) => dir
                .stat(&path, follow)
                .await
                .map(to_descriptor_stat)
                .map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
        })
    }

    async fn open_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path_flags: PathFlags,
        path: String,
        open_flags: OpenFlags,
        flags: DescriptorFlags,
    ) -> FsResult<Resource<DescriptorObject>> {
        let parent = node_of(program, &descriptor)?;
        let dir = match parent.as_dir() {
            Ok(dir) => dir,
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        let (options, rights) = to_open_request(path_flags, open_flags, flags);
        let opened = match dir.open(&path, options, rights).await {
            Ok(node) => Arc::new(node),
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        Ok(Ok(
            program.with(|mut access| access.get().0.resource_add(opened))?
        ))
    }

    async fn remove_directory_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FsResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.remove_directory(&path).await.map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
        })
    }

    async fn rename_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        from: String,
        to_descriptor: Resource<DescriptorObject>,
        to: String,
    ) -> FsResult<()> {
        let from_node = node_of(program, &descriptor)?;
        let to_node = node_of(program, &to_descriptor)?;
        Ok(match (from_node.as_dir(), to_node.as_dir()) {
            (Ok(from_dir), Ok(to_dir)) => from_dir
                .rename_to(&from, to_dir, &to)
                .await
                .map_err(to_error_code),
            (Err(err), _) | (_, Err(err)) => Err(to_error_code(err)),
        })
    }

    async fn unlink_file_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FsResult<()> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.remove_file(&path).await.map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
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

    async fn set_times(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: NewTimestamp,
        _: NewTimestamp,
    ) -> FsResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn set_times_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: PathFlags,
        _: String,
        _: NewTimestamp,
        _: NewTimestamp,
    ) -> FsResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn link_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: PathFlags,
        _: String,
        _: Resource<DescriptorObject>,
        _: String,
    ) -> FsResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn readlink_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: String,
    ) -> FsResult<String> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn symlink_at(
        _: &Accessor<T, Self>,
        _: Resource<DescriptorObject>,
        _: String,
        _: String,
    ) -> FsResult<()> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn metadata_hash(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
    ) -> FsResult<MetadataHashValue> {
        let node = node_of(program, &descriptor)?;
        Ok(node
            .stat()
            .await
            .map(|meta| MetadataHashValue {
                upper: meta.identity.0,
                lower: meta.identity.1,
            })
            .map_err(to_error_code))
    }

    async fn metadata_hash_at(
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path_flags: PathFlags,
        path: String,
    ) -> FsResult<MetadataHashValue> {
        let node = node_of(program, &descriptor)?;
        let follow = path_flags.contains(PathFlags::SYMLINK_FOLLOW);
        Ok(match node.as_dir() {
            Ok(dir) => dir
                .stat(&path, follow)
                .await
                .map(|meta| MetadataHashValue {
                    upper: meta.identity.0,
                    lower: meta.identity.1,
                })
                .map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
        })
    }
}

async fn sync_node(node: Arc<FsNodeCap>) -> FsResult<()> {
    Ok(match node.as_ref() {
        FsNodeCap::File(f) => f.sync().await.map_err(to_error_code),
        FsNodeCap::Dir(_) => Ok(()),
    })
}

fn node_of<T: Send + 'static>(
    program: &Accessor<T, FsHost>,
    descriptor: &Resource<DescriptorObject>,
) -> wasmtime::Result<Arc<FsNodeCap>> {
    Ok(program.with(|mut access| access.get().0.resource_get(descriptor))?)
}

fn readable_file(node: &FsNodeCap) -> Result<FileCap, ErrorCode> {
    let file = node.as_file().map_err(to_error_code)?;
    file.check_read().map_err(stream_check_error)?;
    Ok(file.clone())
}

fn writable_file(node: &FsNodeCap) -> Result<FileCap, ErrorCode> {
    let file = node.as_file().map_err(to_error_code)?;
    file.check_write().map_err(stream_check_error)?;
    Ok(file.clone())
}

fn readable_dir(node: &FsNodeCap) -> Result<DirCap, ErrorCode> {
    let dir = node.as_dir().map_err(to_error_code)?;
    dir.check_read().map_err(stream_check_error)?;
    Ok(dir.clone())
}

fn stream_check_error(err: FileError) -> ErrorCode {
    match err {
        FileError::AccessDenied => ErrorCode::BadDescriptor,
        other => to_error_code(other),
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
