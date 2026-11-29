//! The shell's values that live on the main thread, where Waft's `App` is, as AppKit, Win32 and
//! Flutter's UI thread are their apps': each a `ThreadBound` served by a task of the `App`
//! ([`serve_on_main_thread`]), so the main thread wakes for its calls as for any task, Waft having
//! no other door for work from another thread; and one of the `App`'s entities as such a value
//! holds it ([`AppEntity`]), with the `App`'s handle to update it in a call.
//!
//! The invariant: a call runs in the serving task, never inside the `App`'s own code, so a value
//! may update the `App` through its handle.

use waft::{App, AsyncApp, Context, Entity};
use waos_thread_bound::ThreadBoundCalls;

/// From now on the calls posted on `value`'s handles run on the main thread, in a task of `app`,
/// until every handle is gone.
pub(crate) fn serve_on_main_thread<T: 'static>(app: &App, calls: ThreadBoundCalls<T>, value: T) {
    // Dropping the task's handle detaches it.
    drop(app.spawn(async move |_| calls.serve(value).await));
}

/// One of the `App`'s entities, as a value on the main thread holds it: with the `App`'s handle,
/// to update it in a call.
pub(crate) struct AppEntity<T> {
    app: AsyncApp,
    entity: Entity<T>,
}

impl<T: 'static> AppEntity<T> {
    pub(crate) fn new(app: &App, entity: Entity<T>) -> AppEntity<T> {
        AppEntity {
            app: app.to_async(),
            entity,
        }
    }

    /// What `f` answers with the `App` and the entity.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut App, &Entity<T>) -> R) -> R {
        self.app.update(|app| f(app, &self.entity))
    }

    /// Updates the entity with `f`.
    pub(crate) fn update<R>(&self, f: impl FnOnce(&mut T, &mut Context<T>) -> R) -> R {
        self.with(|app, entity| entity.update(app, f))
    }
}
