//! What WaOS asks of iOS itself on an iPhone or iPad: the memory iOS lets WaOS use
//! (`memory_limit`).

mod memory_limit;

pub(crate) use memory_limit::available_memory;
