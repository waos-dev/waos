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
pub use handles::{Handle, HandleError, HandleTable, Object};
pub use job::{Job, Killed};
pub use pipe::{ByteReader, ByteWriter, PipeReader, PipeWriter, pipe};
pub use process::{ExitStatus, Process, StartError};
pub use revoke::{RevokeGate, RevokeToken};

/// The root of the job tree and the runtime on which processes execute.
pub struct Kernel {
    root_job: Job,
}

impl Kernel {
    pub fn new(runtime: tokio::runtime::Handle) -> Kernel {
        Kernel {
            root_job: Job::root(runtime),
        }
    }

    pub fn root_job(&self) -> Job {
        self.root_job.clone()
    }
}
