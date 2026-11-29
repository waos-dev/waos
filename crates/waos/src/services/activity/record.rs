//! [`ActivityRecord`]: the days kept of what each app did, in the store it is handed, its last
//! [`DAYS_KEPT`] alone, of the apps its caller says are recorded. Which apps are recorded is not
//! the record's to know: WaOS hands the rule with each call (an app installed, whose user keeps a
//! record of it), and the record checks it under its own lock. What was kept of an app goes as
//! WaOS forgets it ([`ActivityRecord::forget`]) or forgets every app no longer recorded
//! ([`ActivityRecord::forget_unrecorded`]); until then, the record answers nothing of an app the
//! rule leaves out.
//!
//! The invariant: a day is kept, read or forgotten under one lock, and the rule is checked under
//! it, so a day kept just as its app stops being recorded is either refused or forgotten after.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tracing::warn;
use waos_capabilities::{AuditDay, DAYS_KEPT};
use waos_package::ProgramId;

use crate::services::activity::ActivityStore;

/// A day.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// What each app did, its last days. Clones are the same.
#[derive(Clone)]
pub struct ActivityRecord {
    shared: Arc<Shared>,
}

struct Shared {
    store: Arc<dyn ActivityStore>,
    /// Held while a day is kept, read or forgotten, so changes happen one at a time.
    changes: Mutex<()>,
}

impl ActivityRecord {
    /// The days kept in `store`.
    pub fn open(store: Arc<dyn ActivityStore>) -> ActivityRecord {
        ActivityRecord {
            shared: Arc::new(Shared {
                store,
                changes: Mutex::default(),
            }),
        }
    }

    /// Keeps `day` of `app`, and removes its days too old to keep; nothing where `is_recorded`, the
    /// rule of the apps recorded, leaves it out.
    pub fn keep(&self, app: &ProgramId, day: &AuditDay, is_recorded: impl Fn(&ProgramId) -> bool) {
        let _changing = self.shared.lock_changes();
        if !is_recorded(app) {
            return;
        }
        let kept = (self.shared.store.keep(app, day)).and_then(|()| self.shared.trim(app, day));
        if let Err(error) = kept {
            warn!(%app, %error, "an app's day is not kept");
        }
    }

    /// The days kept of `app`, newest first; none where `is_recorded` leaves it out.
    pub fn days(&self, app: &ProgramId, is_recorded: impl Fn(&ProgramId) -> bool) -> Vec<AuditDay> {
        let _changing = self.shared.lock_changes();
        if !is_recorded(app) {
            return Vec::new();
        }
        let mut days = self.shared.store.days(app).unwrap_or_else(|error| {
            warn!(%app, %error, "an app's days cannot be read");
            Vec::new()
        });
        days.sort_by_key(|day| std::cmp::Reverse(day.start));
        days.truncate(DAYS_KEPT);
        days
    }

    /// Forgets every day kept of `app`, as it is removed.
    pub fn forget(&self, app: &ProgramId) {
        let _changing = self.shared.lock_changes();
        self.shared.forget(app);
    }

    /// Forgets what is kept of every app `is_recorded` leaves out: as WaOS starts, and as the user
    /// turns a record off.
    pub fn forget_unrecorded(&self, is_recorded: impl Fn(&ProgramId) -> bool) {
        let _changing = self.shared.lock_changes();
        let apps = self.shared.store.apps().unwrap_or_else(|error| {
            warn!(%error, "the apps' days cannot be listed");
            Vec::new()
        });
        for app in apps.iter().filter(|app| !is_recorded(app)) {
            self.shared.forget(app);
        }
    }

    /// The apps a day is kept of, by id, that `is_recorded` holds.
    #[cfg(test)]
    pub fn apps(&self, is_recorded: impl Fn(&ProgramId) -> bool) -> Vec<ProgramId> {
        let _changing = self.shared.lock_changes();
        let mut apps = self.shared.store.apps().unwrap_or_else(|error| {
            warn!(%error, "the apps' days cannot be listed");
            Vec::new()
        });
        apps.retain(|app| is_recorded(app));
        apps.sort();
        apps
    }
}

impl Shared {
    /// Removes the days of `app` older than the [`DAYS_KEPT`] that end with `newest`.
    fn trim(&self, app: &ProgramId, newest: &AuditDay) -> io::Result<()> {
        let oldest = newest.start - DAY * (DAYS_KEPT as u32 - 1);
        for day in self.store.days(app)? {
            if day.start < oldest {
                self.store.remove(app, day.start)?;
            }
        }
        Ok(())
    }

    /// Removes every day kept of `app`. The caller holds the lock.
    fn forget(&self, app: &ProgramId) {
        if let Err(error) = self.store.forget(app) {
            warn!(%app, %error, "an app's days are left");
        }
    }

    /// The lock every change holds.
    fn lock_changes(&self) -> MutexGuard<'_, ()> {
        // It guards nothing a panic could leave half-changed, so its lock is taken back.
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
