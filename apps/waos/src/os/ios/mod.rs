//! What WaOS asks of iOS itself on an iPhone or iPad: the memory iOS lets WaOS use
//! (`memory_limit`); and the signing of apps' code with the user's certificate, where this
//! install may sign (`signing`).

mod memory_limit;
mod signing;

pub(crate) use memory_limit::available_memory;
pub(crate) use signing::{LibrarySigner, SigningCertificate};
