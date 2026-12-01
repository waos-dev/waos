//! What WaOS asks of iOS itself on an iPhone or iPad: whether a debugger is attached, and the
//! memory it makes executable for apps' native code (`jit`); and the memory iOS lets WaOS use
//! (`memory_limit`).

mod jit;
mod memory_limit;

pub(crate) use jit::{DebuggerCodeMemory, is_debugger_attached};
pub(crate) use memory_limit::available_memory;
