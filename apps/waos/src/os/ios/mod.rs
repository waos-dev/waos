//! What WaOS asks of iOS itself on an iPhone or iPad: whether a debugger is attached, and the
//! memory it makes executable for apps' native code (`jit`); the built-in apps' frameworks, whose
//! code it opens to run in place (`frameworks`); and the memory iOS lets WaOS use
//! (`memory_limit`).

mod frameworks;
mod jit;
mod memory_limit;

pub(crate) use frameworks::carried_apps;
pub(crate) use jit::{DebuggerCodeMemory, is_debugger_attached};
pub(crate) use memory_limit::available_memory;
