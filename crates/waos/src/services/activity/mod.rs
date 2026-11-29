//! The activity record: what each app did, one day at a time, as the engine counts it
//! ([`ActivityRecord`]), on this device only, its last seven days. The days are kept in an
//! [`ActivityStore`], in the record's own values: WaOS's files ([`ActivityFiles`]), or memory in a
//! test ([`ActivityInMemory`]). Which apps it records spans the user's settings and what is
//! installed, so WaOS hands that rule with each call, as it hands the record the engine's days.
//!
//! The invariant a later editor will break: how many days are kept, and the check of the rule
//! under the record's lock, are kept here, never by a caller, and nothing but the record writes or
//! removes a day.

mod activity_files;
mod activity_store;
mod record;

pub use activity_files::ActivityFiles;
#[cfg(any(test, feature = "test-support"))]
pub use activity_store::ActivityInMemory;
pub use activity_store::ActivityStore;
pub use record::ActivityRecord;
