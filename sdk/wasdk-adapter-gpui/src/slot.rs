//! Re-entrant callback slot: temporarily takes a callback out while invoking it so GPUI can
//! re-enter the platform/window freely without RefCell borrow panics.

use std::cell::RefCell;

pub(crate) struct Slot<F>(RefCell<Option<F>>);

impl<F> Default for Slot<F> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<F> Slot<F> {
    pub(crate) fn set(&self, callback: F) {
        *self.0.borrow_mut() = Some(callback);
    }

    pub(crate) fn call<R>(&self, f: impl FnOnce(&mut F) -> R) -> Option<R> {
        let mut callback = self.0.borrow_mut().take()?;
        let result = f(&mut callback);
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            *slot = Some(callback);
        }
        Some(result)
    }

    pub(crate) fn take_and_call<R>(&self, f: impl FnOnce(F) -> R) -> Option<R> {
        let callback = self.0.borrow_mut().take()?;
        Some(f(callback))
    }
}
