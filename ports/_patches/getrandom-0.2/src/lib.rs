//! Minimal `getrandom` 0.2 compatibility shim for `wasm32-wasip3` that delegates to
//! `getrandom` 0.4 (`wasi:random/random@0.3.0`), avoiding `wasi_snapshot_preview1` imports.

use core::fmt;
use core::mem::MaybeUninit;
use core::num::NonZeroU32;

/// Compatibility error type matching `getrandom::Error` 0.2.
#[derive(Copy, Clone, Eq, PartialEq)]
pub struct Error(NonZeroU32);

impl Error {
    pub const CUSTOM_START: u32 = 1 << 31;
    pub const INTERNAL_START: u32 = 1 << 30;
    pub const UNSUPPORTED: Error = Error(NonZeroU32::new(Self::INTERNAL_START + 1).unwrap());
    pub const ERRNO_NOT_POSITIVE: Error = Error(NonZeroU32::new(Self::INTERNAL_START + 2).unwrap());

    #[inline]
    pub fn code(&self) -> NonZeroU32 {
        self.0
    }

    #[inline]
    pub fn raw_os_error(&self) -> Option<i32> {
        if self.0.get() < Self::INTERNAL_START {
            Some(self.0.get() as i32)
        } else {
            None
        }
    }
}

impl From<NonZeroU32> for Error {
    #[inline]
    fn from(code: NonZeroU32) -> Self {
        Self(code)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "getrandom::Error({})", self.0)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "getrandom failed (code {})", self.0)
    }
}

impl std::error::Error for Error {}

impl From<Error> for std::io::Error {
    #[inline]
    fn from(err: Error) -> Self {
        std::io::Error::other(err)
    }
}

/// Fill `dest` with cryptographically secure random bytes via `wasi:random/random@0.3.0`.
pub fn getrandom(dest: &mut [u8]) -> Result<(), Error> {
    getrandom_04::fill(dest).map_err(|_| Error::UNSUPPORTED)
}

/// Fill `dest` with cryptographically secure random bytes via `wasi:random/random@0.3.0`.
pub fn getrandom_uninit(dest: &mut [MaybeUninit<u8>]) -> Result<&mut [u8], Error> {
    getrandom_04::fill_uninit(dest).map_err(|_| Error::UNSUPPORTED)
}
