//! Pure-Rust shell rules and view-model projections.
//!
//! Never depends on `waft` widgets or `App`; every function here is unit-tested headlessly.

pub mod deck;
pub mod ios_signing;
pub mod launch;
pub mod launcher;
pub mod placement;
pub mod sources;
