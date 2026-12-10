//! Minimal capability-oriented kernel:
//! - `Job`: hierarchical group of processes and child jobs that terminate together.
//! - `Process`: an async task with a `HandleTable` whose entries are dropped on exit.
//! - `RevokeGate` / `RevokeToken`: hierarchical live revocation for capabilities.

mod env;
mod handles;
mod job;
mod pipe;
mod process;
mod revoke;

pub use env::{Namespace, ProcessEnv};
pub use handles::{HandleError, HandleId, HandleTable, Object};
pub use job::{JobHandle, Killed};
pub use pipe::{ByteReader, ByteWriter, PipeReader, PipeWriter, pipe};
pub use process::{ExitStatus, ProcessHandle, StartError};
pub use revoke::{RevokeGate, RevokeToken};

/// The root of the job tree and the runtime on which processes execute.
pub struct Kernel {
    root_job: JobHandle,
}

impl Kernel {
    pub fn new(runtime: tokio::runtime::Handle) -> Kernel {
        Kernel {
            root_job: JobHandle::root(runtime),
        }
    }

    pub fn root_job(&self) -> JobHandle {
        self.root_job.clone()
    }
}
