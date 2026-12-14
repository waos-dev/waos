//! Standalone WASI 0.3 filesystem bridge.
//!
//! Uses Wasmtime's `HasData` projection (`FsHost` -> `FsView<'_>`) so this crate lives
//! independently of `waos-runner-wasm`. Every WASI `descriptor` maps directly to
//! `Arc<FsHandle>` in the process's `HandleTable`.

mod convert;
mod root;
mod streams;

use std::io;
use std::iter;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use tokio::sync::oneshot;
use waos_bridge_waos_kernel::HandleRep;
use waos_cap_files::{DirHandle, DirRights, FileError, FileHandle, FileRights, FsHandle};
use waos_kernel::{ByteReader, ByteWriter, HandleId, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{
    Access, Accessor, FutureReader, HasData, Lift, Linker, Lower, Resource, StreamReader,
};

use convert::{to_descriptor_flags, to_descriptor_stat, to_error_code, to_open_request};
use streams::{EntriesReader, FileReader, FileWriter, Placement};

pub type DescriptorObject = Arc<FsHandle>;

pub struct FsHost;

impl HasData for FsHost {
    type Data<'a> = FsView<'a>;
}

/// Registers a directory capability as a WASI preopened mount at `guest_path` (e.g. `"/home"`).
/// Sole owner of the mount path invariant (must start with `/` and must not reside under `/svc`).
pub fn mount(
    env: ProcessEnv,
    guest_path: impl Into<String>,
    dir: DirHandle,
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
    Ok(env.bind(guest_path, Arc::new(FsHandle::Dir(dir))))
}

pub struct FsView<'a>(pub &'a mut ProcessHandle);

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
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fn view(wp: &mut WasmProcess) -> FsView<'_> {
            FsView(wp.process_mut())
        }
        types::add_to_linker::<_, FsHost>(linker, view)?;
        preopens::add_to_linker::<_, FsHost>(linker, view)?;
        fs_handles::add_to_linker::<_, FsHost>(linker, view)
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
            .clone_object(HandleId::from_raw(descriptor.rep()))?;
        let dup = self.0.handles().add(obj)?;
        Ok(Resource::new_own(dup.raw()))
    }

    fn export_readonly_descriptor(
        &mut self,
        descriptor: Resource<DescriptorObject>,
    ) -> wasmtime::Result<Resource<HandleRep>> {
        let node = self
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
        let narrowed = match node.as_ref() {
            FsHandle::Dir(dir) => FsHandle::Dir(dir.restrict(DirRights::READ_ONLY)),
            FsHandle::File(file) => FsHandle::File(file.restrict(FileRights::READ_ONLY)),
        };
        let dup = self.0.handles().add(Arc::new(narrowed))?;
        Ok(Resource::new_own(dup.raw()))
    }

    fn export_file_reader(
        &mut self,
        descriptor: Resource<DescriptorObject>,
    ) -> wasmtime::Result<Result<Resource<HandleRep>, String>> {
        let node = self
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
        let Ok(file) = node.as_file() else {
            return Ok(Err("descriptor is not a file".to_owned()));
        };
        let reader: Arc<dyn ByteReader> = Arc::new(FileByteReader {
            file: file.clone(),
            offset: AtomicU64::new(0),
        });
        let handle = self.0.handles().add(reader)?;
        Ok(Ok(Resource::new_own(handle.raw())))
    }

    fn export_file_writer(
        &mut self,
        descriptor: Resource<DescriptorObject>,
        append: bool,
    ) -> wasmtime::Result<Result<Resource<HandleRep>, String>> {
        let node = self
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
        let Ok(file) = node.as_file() else {
            return Ok(Err("descriptor is not a file".to_owned()));
        };
        let writer: Arc<dyn ByteWriter> = Arc::new(FileByteWriter {
            file: file.clone(),
            offset: AtomicU64::new(0),
            append,
        });
        let handle = self.0.handles().add(writer)?;
        Ok(Ok(Resource::new_own(handle.raw())))
    }
}

struct FileByteReader {
    file: FileHandle,
    offset: AtomicU64,
}

#[async_trait]
impl ByteReader for FileByteReader {
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>> {
        let pos = self.offset.load(Ordering::Relaxed);
        let bytes = self
            .file
            .read(pos, max_bytes)
            .await
            .map_err(|e| io::Error::other(e.to_string()))?;
        self.offset.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(bytes)
    }
}

struct FileByteWriter {
    file: FileHandle,
    offset: AtomicU64,
    append: bool,
}

#[async_trait]
impl ByteWriter for FileByteWriter {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        if self.append {
            self.file
                .append(bytes)
                .await
                .map_err(|e| io::Error::other(e.to_string()))
        } else {
            let len = bytes.len() as u64;
            let pos = self.offset.fetch_add(len, Ordering::Relaxed);
            self.file
                .write(pos, bytes)
                .await
                .map_err(|e| io::Error::other(e.to_string()))
        }
    }
}

impl preopens::Host for FsView<'_> {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<DescriptorObject>, String)>> {
        let root = root::namespace_root_cap(self.0.clone());
        let id = self.0.handles().add(root)?;
        Ok(vec![(Resource::new_own(id.raw()), "/".to_owned())])
    }
}

impl types::Host for FsView<'_> {}

impl types::HostDescriptor for FsView<'_> {
    fn drop(&mut self, descriptor: Resource<DescriptorObject>) -> wasmtime::Result<()> {
        self.0
            .handles()
            .close(HandleId::from_raw(descriptor.rep()))?;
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
        let node = program
            .get()
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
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
        let node = program
            .get()
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
        let file = writable_file(&node);
        write_stream(&mut program, file, data, Placement::At(offset))
    }

    fn append_via_stream(
        mut program: Access<'_, T, Self>,
        descriptor: Resource<DescriptorObject>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        let node = program
            .get()
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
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
        let node = program
            .get()
            .0
            .handles()
            .get::<FsHandle>(HandleId::from_raw(descriptor.rep()))?;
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
            FsHandle::Dir(_) => DescriptorType::Directory,
            FsHandle::File(_) => DescriptorType::RegularFile,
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
        if open_flags.contains(OpenFlags::DIRECTORY)
            && (open_flags.contains(OpenFlags::CREATE)
                || open_flags.contains(OpenFlags::EXCLUSIVE)
                || open_flags.contains(OpenFlags::TRUNCATE))
        {
            return Ok(Err(ErrorCode::Invalid));
        }
        let parent = node_of(program, &descriptor)?;
        let dir = match parent.as_dir() {
            Ok(dir) => dir,
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        let opened = if let Some(ns_root) = dir.downcast_inner::<root::NamespaceRootDir>() {
            match dir.check_alive() {
                Ok(()) => {
                    ns_root
                        .open_handle(dir.rights(), path_flags, &path, open_flags, flags)
                        .await
                }
                Err(err) => Err(err),
            }
        } else {
            let (options, rights) = to_open_request(dir.rights(), path_flags, open_flags, flags);
            dir.open(&path, options, rights).await
        };
        let opened = match opened {
            Ok(node) => Arc::new(node),
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        let id = program.with(|mut access| access.get().0.handles().add(opened))?;
        Ok(Ok(Resource::new_own(id.raw())))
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
        let result = match (from_node.as_dir(), to_node.as_dir()) {
            (Ok(from_dir), Ok(to_dir)) => resolve_and_rename(from_dir, &from, to_dir, &to).await,
            (Err(err), _) | (_, Err(err)) => Err(err),
        };
        Ok(result.map_err(to_error_code))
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
        program: &Accessor<T, Self>,
        descriptor: Resource<DescriptorObject>,
        path: String,
    ) -> FsResult<String> {
        let node = node_of(program, &descriptor)?;
        Ok(match node.as_dir() {
            Ok(dir) => dir.read_link(&path).await.map_err(to_error_code),
            Err(err) => Err(to_error_code(err)),
        })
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

async fn sync_node(node: Arc<FsHandle>) -> FsResult<()> {
    Ok(match node.as_ref() {
        FsHandle::File(f) => f.sync().await.map_err(to_error_code),
        FsHandle::Dir(_) => Ok(()),
    })
}

async fn resolve_and_rename(
    from_dir: &DirHandle,
    from: &str,
    to_dir: &DirHandle,
    to: &str,
) -> Result<(), FileError> {
    let (from_mount, resolved_from_dir, resolved_from) =
        if let Some(ns) = from_dir.downcast_inner::<root::NamespaceRootDir>() {
            from_dir.check_alive()?;
            let (mount, dir, rest) = ns.resolve_rename_target(from_dir.rights(), from)?;
            (Some(mount), dir, rest)
        } else {
            (None, from_dir.clone(), from.to_owned())
        };

    let (to_mount, resolved_to_dir, resolved_to) =
        if let Some(ns) = to_dir.downcast_inner::<root::NamespaceRootDir>() {
            to_dir.check_alive()?;
            let (mount, dir, rest) = ns.resolve_rename_target(to_dir.rights(), to)?;
            (Some(mount), dir, rest)
        } else {
            (None, to_dir.clone(), to.to_owned())
        };

    if let (Some(a), Some(b)) = (&from_mount, &to_mount)
        && a != b
    {
        return Err(FileError::CrossDevice);
    }

    resolved_from_dir
        .rename_to(&resolved_from, &resolved_to_dir, &resolved_to)
        .await
}

fn node_of<T: Send + 'static>(
    program: &Accessor<T, FsHost>,
    descriptor: &Resource<DescriptorObject>,
) -> wasmtime::Result<Arc<FsHandle>> {
    let id = HandleId::from_raw(descriptor.rep());
    Ok(program.with(|mut access| access.get().0.handles().get(id))?)
}

fn readable_file(node: &FsHandle) -> Result<FileHandle, ErrorCode> {
    let file = node.as_file().map_err(to_error_code)?;
    file.check_read().map_err(stream_check_error)?;
    Ok(file.clone())
}

fn writable_file(node: &FsHandle) -> Result<FileHandle, ErrorCode> {
    let file = node.as_file().map_err(to_error_code)?;
    file.check_write().map_err(stream_check_error)?;
    Ok(file.clone())
}

fn readable_dir(node: &FsHandle) -> Result<DirHandle, ErrorCode> {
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
    file: Result<FileHandle, ErrorCode>,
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
