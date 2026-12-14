//! Per-process handle table holding strongly-typed capability objects.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

/// A process-local handle number (0 is never valid).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HandleId(u32);

impl HandleId {
    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn from_raw(raw: u32) -> HandleId {
        HandleId(raw)
    }
}

/// Type-erased capability object stored in a `HandleTable`.
///
/// An `Object` holds one or more typed interfaces (e.g., a TTY stream handle exposing both
/// `dyn ByteReader` and `dyn Terminal`), queried uniformly via [`Object::get`].
#[derive(Clone)]
pub struct Object(Arc<[Arc<dyn Any + Send + Sync>]>);

impl Object {
    pub fn get<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.0
            .iter()
            .find_map(|interface| interface.downcast_ref::<Arc<T>>().cloned())
    }

    /// Attaches an additional typed interface to this capability object.
    pub fn with<T: ?Sized + Send + Sync + 'static>(self, interface: Arc<T>) -> Self {
        let mut interfaces = self.0.to_vec();
        interfaces.push(Arc::new(interface));
        Object(Arc::from(interfaces))
    }
}

impl<T: ?Sized + Send + Sync + 'static> From<Arc<T>> for Object {
    fn from(object: Arc<T>) -> Object {
        Object(Arc::from([Arc::new(object) as Arc<dyn Any + Send + Sync>]))
    }
}

#[derive(Default)]
pub struct HandleTable {
    entries: Mutex<Entries>,
}

#[derive(Default)]
struct Entries {
    objects: HashMap<HandleId, Object>,
    last_handle: u32,
    closed: bool,
}

impl HandleTable {
    pub fn add(&self, object: impl Into<Object>) -> Result<HandleId, HandleError> {
        let object = object.into();
        let mut entries = self.lock();
        if entries.closed {
            return Err(HandleError::ProcessEnded);
        }
        let handle = entries.unused_handle();
        entries.objects.insert(handle, object);
        Ok(handle)
    }

    pub fn get<T: ?Sized + Send + Sync + 'static>(
        &self,
        handle: HandleId,
    ) -> Result<Arc<T>, HandleError> {
        let entries = self.lock();
        let object = entries.objects.get(&handle).ok_or(HandleError::NotFound)?;
        object.get().ok_or(HandleError::WrongType)
    }

    /// Clones the underlying `Object` without removing `handle` (e.g. for explicit delegation).
    pub fn clone_object(&self, handle: HandleId) -> Result<Object, HandleError> {
        self.lock()
            .objects
            .get(&handle)
            .cloned()
            .ok_or(HandleError::NotFound)
    }

    pub fn take(&self, handle: HandleId) -> Result<Object, HandleError> {
        self.lock()
            .objects
            .remove(&handle)
            .ok_or(HandleError::NotFound)
    }

    pub fn close(&self, handle: HandleId) -> Result<(), HandleError> {
        let object = self.take(handle)?;
        drop(object);
        Ok(())
    }

    pub(crate) fn close_all(&self) {
        let objects = {
            let mut entries = self.lock();
            entries.closed = true;
            std::mem::take(&mut entries.objects)
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(objects)));
    }

    fn lock(&self) -> MutexGuard<'_, Entries> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Entries {
    fn unused_handle(&mut self) -> HandleId {
        loop {
            self.last_handle = self.last_handle.wrapping_add(1);
            let handle = HandleId(self.last_handle);
            if self.last_handle != 0 && !self.objects.contains_key(&handle) {
                return handle;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleError {
    NotFound,
    WrongType,
    ProcessEnded,
}

impl fmt::Display for HandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandleError::NotFound => f.write_str("no object under this handle"),
            HandleError::WrongType => f.write_str("the object has a different type"),
            HandleError::ProcessEnded => f.write_str("the process has ended"),
        }
    }
}

impl std::error::Error for HandleError {}

#[cfg(test)]
mod tests {
    use super::*;

    trait Foo: Send + Sync {
        fn foo(&self) -> u32;
    }

    trait Bar: Send + Sync {
        fn bar(&self) -> &'static str;
    }

    struct Impl;
    impl Foo for Impl {
        fn foo(&self) -> u32 {
            42
        }
    }
    impl Bar for Impl {
        fn bar(&self) -> &'static str {
            "ok"
        }
    }

    #[test]
    fn object_exposes_primary_and_attached_interfaces() {
        let imp = Arc::new(Impl);
        let obj = Object::from(imp.clone() as Arc<dyn Foo>).with(imp as Arc<dyn Bar>);

        assert_eq!(obj.get::<dyn Foo>().unwrap().foo(), 42);
        assert_eq!(obj.get::<dyn Bar>().unwrap().bar(), "ok");
        assert!(obj.get::<String>().is_none());

        let cloned = obj.clone();
        assert_eq!(cloned.get::<dyn Foo>().unwrap().foo(), 42);
        assert_eq!(cloned.get::<dyn Bar>().unwrap().bar(), "ok");
    }
}
