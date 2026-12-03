//! The device files every process sees in `/dev`, as a Unix system's `/dev` holds them: served by
//! the engine itself, never mounted from the machine, so they are the same on every system WaOS
//! runs on. Today `/dev/null`, which reads as empty and takes whatever is written to it; a
//! terminal's `/dev/tty` is another [`DeviceFile`], once WaOS keeps terminals.
//!
//! The invariant: a device file reaches nothing of the machine; what it reads and what it takes
//! is the engine's own.

use std::path::Path;

use super::descriptor::OpenMode;
use super::status::{DescriptorStat, MetadataHashValue};

/// A device file, which the mount table puts at its path above the mounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceFile {
    /// `/dev/null`: reading it gives the end of the file at once, and writing it takes everything.
    Null,
}

/// A device file as a process opened it: for reading, for writing, or both. Public, as
/// [`Descriptor`](super::Descriptor), which holds it, is; the crate does not export it.
#[derive(Clone, Copy, Debug)]
pub struct OpenDevice {
    pub(crate) device: DeviceFile,
    pub(crate) open_mode: OpenMode,
}

impl DeviceFile {
    /// The device files every process sees.
    pub(crate) const EVERY_PROCESS: [DeviceFile; 1] = [DeviceFile::Null];

    /// Where a process sees it.
    pub(crate) fn at(self) -> &'static Path {
        match self {
            DeviceFile::Null => Path::new("/dev/null"),
        }
    }

    /// Reads into `buffer`, and answers how many bytes it read: none at the end.
    pub(crate) fn read(self, _buffer: &mut [u8]) -> usize {
        match self {
            DeviceFile::Null => 0,
        }
    }

    /// Writes `bytes`, and answers how many it took.
    pub(crate) fn write(self, bytes: &[u8]) -> usize {
        match self {
            DeviceFile::Null => bytes.len(),
        }
    }

    /// Its status: a character device, as on a Unix system.
    pub(crate) fn status(self) -> DescriptorStat {
        DescriptorStat::device_file()
    }

    /// The hash of its path, its only identity.
    pub(crate) fn metadata_hash(self) -> MetadataHashValue {
        MetadataHashValue::of_device_file(self.at())
    }
}
