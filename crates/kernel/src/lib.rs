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
mod suspend;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use env::{Namespace, ProcessEnv};
pub use handles::{HandleError, HandleId, HandleTable, Object};
pub use job::{JobError, JobHandle, JobId, JobRights};
pub use pipe::{ByteReader, ByteWriter, PipeReader, PipeWriter, pipe};
pub use process::{ExitStatus, ProcessHandle, ProcessId, ProcessRights, StartError};
pub use revoke::{RevocableReceiver, RevocableStream, RevokeGate, RevokeToken, WatchStream};
pub use suspend::{SuspendGate, SuspendToken, WatchedFuture};

/// Shared per-kernel state (executor handle and monotonic ID allocators).
pub(crate) struct KernelState {
    runtime: tokio::runtime::Handle,
    next_job_id: AtomicU64,
    next_process_id: AtomicU64,
}

impl KernelState {
    fn new(runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime,
            next_job_id: AtomicU64::new(1),
            next_process_id: AtomicU64::new(1),
        }
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    pub(crate) fn alloc_job_id(&self) -> JobId {
        JobId::new(self.next_job_id.fetch_add(1, Ordering::Relaxed))
    }

    pub(crate) fn alloc_process_id(&self) -> ProcessId {
        ProcessId::new(self.next_process_id.fetch_add(1, Ordering::Relaxed))
    }
}

/// The root of the job tree and the runtime on which processes execute.
pub struct Kernel {
    root_job: JobHandle,
}

impl Kernel {
    pub fn new(runtime: tokio::runtime::Handle) -> Kernel {
        let state = Arc::new(KernelState::new(runtime));
        Kernel {
            root_job: JobHandle::root(state),
        }
    }

    pub fn root_job(&self) -> JobHandle {
        self.root_job.clone()
    }
}
