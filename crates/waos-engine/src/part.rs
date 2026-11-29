//! One part of the shell or the device, as an app's state holds it ([`Part`]): the whole, which
//! the engine keeps once, and which of its parts this is, so no app's state copies a part.
//!
//! The invariant: a part is made only where the whole has it, and a whole never changes once the
//! engine has it, so a part always reaches what it was made for.

use std::ops::Deref;
use std::sync::Arc;

use crate::device::Device;
use crate::shell::Shell;

/// A part of the shell.
pub(crate) type ShellPart<T> = Part<Shell, T>;

/// A part of the device.
pub(crate) type DevicePart<T> = Part<Device, T>;

/// One part of `W`, reached through the whole.
pub(crate) struct Part<W: 'static, T: ?Sized + 'static> {
    whole: Arc<W>,
    part: fn(&W) -> Option<&T>,
}

impl<W, T: ?Sized> Part<W, T> {
    /// The part of `whole` that `part` picks; none where `whole` has none.
    pub(crate) fn of(whole: &Arc<W>, part: fn(&W) -> Option<&T>) -> Option<Part<W, T>> {
        part(whole)?;
        Some(Part {
            whole: Arc::clone(whole),
            part,
        })
    }

    /// The part of `whole` that `part` picks; none where there is no whole, as an engine with no
    /// shell has none, or the whole has no such part.
    pub(crate) fn within(whole: Option<&Arc<W>>, part: fn(&W) -> Option<&T>) -> Option<Part<W, T>> {
        whole.and_then(|whole| Part::of(whole, part))
    }
}

impl<W, T: ?Sized> Deref for Part<W, T> {
    type Target = T;

    fn deref(&self) -> &T {
        (self.part)(&self.whole).expect("a part is made only where its whole has it")
    }
}

impl<W, T: ?Sized> Clone for Part<W, T> {
    fn clone(&self) -> Part<W, T> {
        Part {
            whole: Arc::clone(&self.whole),
            part: self.part,
        }
    }
}
