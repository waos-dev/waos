//! Frames in shared memory, for a device that imports no dmabuf (Mesa's lavapipe, a GPU without
//! `VK_EXT_image_drm_format_modifier`): a `memfd` of BGRA rows the compositor maps as a `wl_shm`
//! buffer (Waft's [`ShmBuffer`]), as Chromium's software output does. The app draws into a plain
//! texture on its own device; handing the frame over copies the texture into a buffer the CPU maps
//! ([`copy_out`]), and once that copy's submission is done the presenter writes the rows into the
//! memory ([`Readback::finish`]) before the compositor is handed it.
//!
//! The invariants a later editor must keep: the memory is exactly `stride * height` bytes and
//! sealed against shrinking, since a `wl_shm` pool larger than its file ends the connection; and
//! the rows are written only while the frame's lease is held, so never while the compositor still
//! reads the buffer.

use std::borrow::Cow;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, mpsc};

use waft_embedder::image_codecs::{ImageError, ImageErrorKind};
use waft_embedder::{
    HardwareBuffer, HardwareBufferAllocator, HardwareBufferFormat, HardwareBufferUsage,
};
use waft_embedder_winit::ShmBuffer;
use waos_cap_gpu::GpuObject;
use wgpu_core::global::Global;
use wgpu_core::id::{BufferId, DeviceId, QueueId, TextureId};
use wgpu_types::{COPY_BYTES_PER_ROW_ALIGNMENT, TextureUsages};

use super::super::{SurfaceRelease, SurfaceTextureSpec};

const BYTES_PER_PIXEL: u32 = 4;

/// Allocates frames in shared memory the compositor maps.
pub(in crate::os) struct SharedMemoryAllocator;

impl HardwareBufferAllocator for SharedMemoryAllocator {
    fn allocate(
        &self,
        width: u32,
        height: u32,
        format: HardwareBufferFormat,
        _usage: HardwareBufferUsage,
    ) -> Result<Arc<dyn HardwareBuffer>, ImageError> {
        if format != HardwareBufferFormat::Bgra8 {
            return Err(ImageError::new(
                ImageErrorKind::Unsupported,
                format!("shared memory frames are Bgra8, not {format:?}"),
            ));
        }
        let stride = width * BYTES_PER_PIXEL;
        let fd = memory_file(u64::from(stride) * u64::from(height))
            .map_err(|error| ImageError::new(ImageErrorKind::OutOfMemory, error))?;
        let buffer = ShmBuffer::new(fd, [width, height], stride).ok_or_else(|| {
            ImageError::new(
                ImageErrorKind::Other,
                format!("{width}x{height} pixels do not fit a wl_shm buffer"),
            )
        })?;
        Ok(Arc::new(buffer))
    }
}

/// A `memfd` of `length` bytes, sealed against shrinking.
fn memory_file(length: u64) -> Result<OwnedFd, String> {
    let length = libc::off_t::try_from(length).map_err(|_| "frame too large".to_owned())?;
    // SAFETY: calls of the C library on a name it copies and the fd it returns, which is owned
    // from here on.
    unsafe {
        let fd = libc::memfd_create(
            c"waos frame".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        );
        if fd < 0 {
            return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
        }
        let fd = OwnedFd::from_raw_fd(fd);
        if libc::ftruncate(fd.as_raw_fd(), length) != 0 {
            return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
        }
        libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK);
        Ok(fd)
    }
}

/// The texture the app draws a frame into, on its own device, which [`copy_out`] copies from.
pub(super) fn texture(
    gpu: &Global,
    device_id: DeviceId,
    spec: &SurfaceTextureSpec<'_>,
) -> Result<TextureId, String> {
    let descriptor = wgpu_types::TextureDescriptor {
        label: Some(Cow::Borrowed("waos-shared-memory-surface")),
        size: extent(spec.width, spec.height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu_types::TextureDimension::D2,
        format: spec.format,
        usage: spec.usage | TextureUsages::COPY_SRC,
        view_formats: spec.view_formats.to_vec(),
    };
    let (texture_id, error) = gpu.device_create_texture(device_id, &descriptor, None);
    match error {
        Some(error) => {
            gpu.texture_drop(texture_id);
            Err(format!("creating a shared memory frame's texture: {error}"))
        }
        None => Ok(texture_id),
    }
}

/// Copies the frame in `texture` into a buffer the CPU maps, submitted on `queue_id`; its
/// [`Readback`] writes the rows into `buffer`'s memory once the copy is done.
pub(super) fn copy_out(
    gpu: &Arc<Global>,
    device_id: DeviceId,
    queue_id: QueueId,
    texture_id: TextureId,
    buffer: &Arc<dyn HardwareBuffer>,
) -> Result<SurfaceRelease, String> {
    let (width, height) = (buffer.width(), buffer.height());
    let padded_row = (width * BYTES_PER_PIXEL).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let size = u64::from(padded_row) * u64::from(height);
    let label = Some(Cow::Borrowed("waos-shared-memory-readback"));
    let (staging_id, error) = gpu.device_create_buffer(
        device_id,
        &wgpu_types::BufferDescriptor {
            label: label.clone(),
            size,
            usage: wgpu_types::BufferUsages::COPY_DST | wgpu_types::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        },
        None,
    );
    let staging = GpuObject::new(staging_id, gpu);
    if let Some(error) = error {
        return Err(format!("creating the readback buffer: {error}"));
    }
    let (encoder_id, error) = gpu.device_create_command_encoder(
        device_id,
        &wgpu_types::CommandEncoderDescriptor {
            label: label.clone(),
        },
        None,
    );
    let encoder = GpuObject::new(encoder_id, gpu);
    if let Some(error) = error {
        return Err(format!("creating the readback encoder: {error}"));
    }
    gpu.command_encoder_copy_texture_to_buffer(
        encoder.id(),
        &wgpu_types::TexelCopyTextureInfo {
            texture: texture_id,
            mip_level: 0,
            origin: wgpu_types::Origin3d::ZERO,
            aspect: wgpu_types::TextureAspect::All,
        },
        &wgpu_types::TexelCopyBufferInfo {
            buffer: staging.id(),
            layout: wgpu_types::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        &extent(width, height),
    )
    .map_err(|error| format!("copying the frame out: {error}"))?;
    let (commands_id, error) = gpu.command_encoder_finish(
        encoder.id(),
        &wgpu_types::CommandBufferDescriptor { label },
        None,
    );
    let commands = GpuObject::new(commands_id, gpu);
    if let Some((_, error)) = error {
        return Err(format!("finishing the readback commands: {error}"));
    }
    let submission = gpu
        .queue_submit(queue_id, &[commands.id()])
        .map_err(|(_, error)| format!("submitting the readback: {error}"))?;
    Ok(SurfaceRelease {
        submission: Some(submission),
        readback: Some(super::super::Readback(Readback {
            device_id,
            staging,
            buffer: Arc::clone(buffer),
            padded_row,
        })),
    })
}

/// A frame copied into `staging` on its way into `buffer`'s shared memory.
pub(in crate::os) struct Readback {
    device_id: DeviceId,
    staging: GpuObject<BufferId>,
    buffer: Arc<dyn HardwareBuffer>,
    padded_row: u32,
}

impl Readback {
    /// Maps the copy, once its submission is done, and writes its rows into the memory.
    pub(super) fn finish(self) -> Result<(), String> {
        let gpu = self.staging.instance();
        let shared = (&*self.buffer as &dyn std::any::Any)
            .downcast_ref::<ShmBuffer>()
            .ok_or_else(|| "a readback's buffer is not shared memory".to_owned())?;
        let height = self.buffer.height();
        let size = u64::from(self.padded_row) * u64::from(height);
        let (mapped, map_result) = mpsc::channel();
        gpu.buffer_map_async(
            self.staging.id(),
            0,
            Some(size),
            wgpu_core::resource::BufferMapOperation {
                host: wgpu_core::device::HostMap::Read,
                callback: Some(Box::new(move |result| {
                    let _ = mapped.send(result);
                })),
            },
        )
        .map_err(|error| format!("mapping the readback buffer: {error}"))?;
        gpu.device_poll(self.device_id, wgpu_types::PollType::wait_indefinitely())
            .map_err(|error| format!("waiting for the readback buffer: {error}"))?;
        map_result
            .try_recv()
            .map_err(|_| "the readback buffer was not mapped".to_owned())?
            .map_err(|error| format!("mapping the readback buffer: {error}"))?;
        let (pointer, length) = gpu
            .buffer_get_mapped_range(self.staging.id(), 0, Some(size))
            .map_err(|error| format!("reading the readback buffer: {error}"))?;
        // SAFETY: wgpu-core mapped `length` bytes at `pointer` for reading, which stay mapped
        // until `buffer_unmap` below.
        let rows = unsafe { std::slice::from_raw_parts(pointer.as_ptr(), length as usize) };
        let written = write_rows(shared, rows, self.padded_row as usize);
        let _ = gpu.buffer_unmap(self.staging.id());
        written
    }
}

/// Writes `rows`, `padded_row` bytes apart, into `shared`'s memory, `stride` bytes apart.
fn write_rows(shared: &ShmBuffer, rows: &[u8], padded_row: usize) -> Result<(), String> {
    let row_bytes = (shared.width() * BYTES_PER_PIXEL) as usize;
    let stride = shared.stride() as usize;
    let height = shared.height() as usize;
    let length = stride * height;
    if rows.len() < padded_row * height {
        return Err("the readback buffer is shorter than its frame".to_owned());
    }
    // SAFETY: the memory is at least `stride * height` bytes (the allocator sized it and
    // `ShmBuffer::new` checked it), mapped shared for writing and unmapped before this returns.
    unsafe {
        let mapped = libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            shared.fd().as_raw_fd(),
            0,
        );
        if mapped == libc::MAP_FAILED {
            return Err(format!(
                "mapping a frame's shared memory: {}",
                std::io::Error::last_os_error()
            ));
        }
        let memory = std::slice::from_raw_parts_mut(mapped.cast::<u8>(), length);
        for row in 0..height {
            memory[row * stride..row * stride + row_bytes]
                .copy_from_slice(&rows[row * padded_row..row * padded_row + row_bytes]);
        }
        libc::munmap(mapped, length);
    }
    Ok(())
}

fn extent(width: u32, height: u32) -> wgpu_types::Extent3d {
    wgpu_types::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_allocated_as_shared_memory_of_its_rows() {
        let buffer = SharedMemoryAllocator
            .allocate(3, 2, HardwareBufferFormat::Bgra8, HardwareBufferUsage::ALL)
            .unwrap();
        let shared = (&*buffer as &dyn std::any::Any)
            .downcast_ref::<ShmBuffer>()
            .unwrap();

        assert_eq!(shared.stride(), 12);
        assert_eq!(
            std::fs::File::from(shared.fd().try_clone().unwrap())
                .metadata()
                .unwrap()
                .len(),
            24
        );
    }

    #[test]
    fn rows_are_written_without_their_copy_padding() {
        let buffer = SharedMemoryAllocator
            .allocate(1, 2, HardwareBufferFormat::Bgra8, HardwareBufferUsage::ALL)
            .unwrap();
        let shared = (&*buffer as &dyn std::any::Any)
            .downcast_ref::<ShmBuffer>()
            .unwrap();
        let mut rows = vec![0u8; 16];
        rows[..4].copy_from_slice(&[1, 2, 3, 4]);
        rows[8..12].copy_from_slice(&[5, 6, 7, 8]);

        write_rows(shared, &rows, 8).unwrap();

        let memory = std::fs::read(format!("/proc/self/fd/{}", shared.fd().as_raw_fd())).unwrap();
        assert_eq!(memory, [1, 2, 3, 4, 5, 6, 7, 8]);
    }
}
