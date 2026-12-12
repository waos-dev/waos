//! Hierarchical jobs: killing a job cascades to every child job and process.
//!
//! `JobHandle` is a rights-checked, live-revocable capability handle to a `Job`.
//! Holding a `JobHandle` with `JobRights::INSPECT` lets an observer enumerate live child
//! jobs/processes and await state changes via `revision()` / `wait_change()` without being
//! able to spawn or kill.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use tokio::sync::watch;

use crate::KernelState;
use crate::env::ProcessEnv;
use crate::process::{Process, ProcessHandle, ProcessRights};
use crate::revoke::{RevokeGate, RevokeToken};
use crate::suspend::{SuspendGate, SuspendToken};

/// Unique identifier for a `Job` within its `Kernel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(u64);

impl JobId {
    pub(crate) fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "job-{}", self.0)
    }
}

/// Rights held on a `JobHandle` (monotonically propagated to handles obtained through it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobRights {
    pub inspect: bool,
    pub manage: bool,
    pub kill: bool,
}

impl JobRights {
    pub const ALL: Self = Self {
        inspect: true,
        manage: true,
        kill: true,
    };

    pub const INSPECT: Self = Self {
        inspect: true,
        manage: false,
        kill: false,
    };

    pub const INSPECT_AND_KILL: Self = Self {
        inspect: true,
        manage: false,
        kill: true,
    };

    pub fn intersect(self, other: Self) -> Self {
        Self {
            inspect: self.inspect && other.inspect,
            manage: self.manage && other.manage,
            kill: self.kill && other.kill,
        }
    }
}

/// Rights-checked, live-revocable capability handle to a `Job`.
#[derive(Clone)]
pub struct JobHandle {
    inner: Arc<Job>,
    rights: JobRights,
    revoke: RevokeToken,
}

pub(crate) struct Job {
    id: JobId,
    kernel: Arc<KernelState>,
    _parent: Option<Arc<Job>>,
    suspend: SuspendGate,
    children: Mutex<Children>,
    revision: watch::Sender<u64>,
}

#[derive(Default)]
struct Children {
    killed: bool,
    jobs: Vec<Weak<Job>>,
    processes: Vec<Weak<Process>>,
}

impl JobHandle {
    pub(crate) fn root(kernel: Arc<KernelState>) -> JobHandle {
        let id = kernel.alloc_job_id();
        JobHandle {
            inner: Arc::new(Job {
                id,
                kernel,
                _parent: None,
                suspend: SuspendGate::new(),
                children: Mutex::default(),
                revision: watch::Sender::new(0),
            }),
            rights: JobRights::ALL,
            revoke: RevokeToken::never(),
        }
    }

    pub(crate) fn from_inner(inner: Arc<Job>, rights: JobRights, revoke: RevokeToken) -> Self {
        Self {
            inner,
            rights,
            revoke,
        }
    }

    pub(crate) fn inner(&self) -> &Arc<Job> {
        &self.inner
    }

    pub fn id(&self) -> JobId {
        self.inner.id
    }

    pub fn rights(&self) -> JobRights {
        self.rights
    }

    pub fn revoke_token(&self) -> &RevokeToken {
        &self.revoke
    }

    /// Produces a strictly equal-or-weaker `JobHandle` inheriting the same revocation token.
    pub fn restrict(&self, rights: JobRights) -> Self {
        Self {
            inner: self.inner.clone(),
            rights: self.rights.intersect(rights),
            revoke: self.revoke.clone(),
        }
    }

    /// Produces a strictly equal-or-weaker `JobHandle` guarded by a new child `RevokeGate`.
    /// Revoking either the parent token or the returned gate invalidates the handle.
    pub fn restrict_revocable(&self, rights: JobRights) -> (Self, RevokeGate) {
        let gate = self.revoke.child_gate();
        let handle = Self {
            inner: self.inner.clone(),
            rights: self.rights.intersect(rights),
            revoke: gate.token(),
        };
        (handle, gate)
    }

    pub fn is_killed(&self) -> bool {
        self.inner.is_killed()
    }

    /// Returns a read-only [`SuspendToken`] reflecting this job's (and its ancestors') suspension
    /// state, used by runners to pause execution at 0% CPU.
    pub fn suspend_token(&self) -> SuspendToken {
        self.inner.suspend.token()
    }

    /// Returns whether this job (or any ancestor job) is currently suspended.
    pub fn is_suspended(&self) -> bool {
        self.inner.suspend.is_suspended()
    }

    /// Reversibly suspends or resumes this job and every descendant job beneath it.
    pub fn set_suspended(&self, suspended: bool) -> Result<(), JobError> {
        self.check(self.rights.manage)?;
        self.inner.suspend.set_suspended(suspended);
        Ok(())
    }

    fn check(&self, allowed: bool) -> Result<(), JobError> {
        if self.revoke.is_revoked() {
            return Err(JobError::Revoked);
        }
        if !allowed {
            return Err(JobError::AccessDenied);
        }
        Ok(())
    }

    /// Current monotonic change counter for this job (bumps on child/process create, exit, kill).
    pub fn revision(&self) -> Result<u64, JobError> {
        self.check(self.rights.inspect)?;
        Ok(*self.inner.revision.borrow())
    }

    /// Waits until this job's revision differs from `seen`, or returns immediately if revoked.
    pub async fn wait_change(&self, seen: u64) -> Result<u64, JobError> {
        self.check(self.rights.inspect)?;
        let mut rx = self.inner.revision.subscribe();
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(JobError::Revoked),
            res = rx.wait_for(|&rev| rev != seen) => match res {
                Ok(rev) => Ok(*rev),
                Err(_) => Err(JobError::Killed),
            },
        }
    }

    pub fn create_child(&self) -> Result<JobHandle, JobError> {
        self.check(self.rights.manage)?;
        let mut children = self.inner.lock()?;
        let child = Arc::new(Job {
            id: self.inner.kernel.alloc_job_id(),
            kernel: self.inner.kernel.clone(),
            _parent: Some(self.inner.clone()),
            suspend: self.inner.suspend.child(),
            children: Mutex::default(),
            revision: watch::Sender::new(0),
        });
        children.jobs.retain(|j| j.strong_count() > 0);
        children.jobs.push(Arc::downgrade(&child));
        self.inner.bump();
        Ok(JobHandle::from_inner(
            child,
            self.rights,
            self.revoke.clone(),
        ))
    }

    pub fn create_process(&self, name: &str, env: ProcessEnv) -> Result<ProcessHandle, JobError> {
        self.check(self.rights.manage)?;
        ProcessHandle::new(self, name, env)
    }

    pub fn kill(&self) -> Result<(), JobError> {
        self.check(self.rights.kill)?;
        self.inner.kill();
        Ok(())
    }

    /// Returns handles to all live, non-killed direct child jobs (inheriting `self.rights`).
    pub fn children(&self) -> Result<Vec<JobHandle>, JobError> {
        self.check(self.rights.inspect)?;
        let mut children = self.inner.children_lock();
        let mut live = Vec::new();
        children.jobs.retain(|weak| match weak.upgrade() {
            Some(job) if !job.is_killed() => {
                live.push(JobHandle::from_inner(job, self.rights, self.revoke.clone()));
                true
            }
            _ => false,
        });
        Ok(live)
    }

    /// Returns handles to all currently alive direct processes (inheriting attenuated rights).
    pub fn processes(&self) -> Result<Vec<ProcessHandle>, JobError> {
        self.check(self.rights.inspect)?;
        let proc_rights = ProcessRights::from_job_rights(self.rights);
        let mut children = self.inner.children_lock();
        let mut live = Vec::new();
        children.processes.retain(|weak| match weak.upgrade() {
            Some(proc) if proc.is_alive() => {
                live.push(ProcessHandle::from_inner(
                    proc,
                    proc_rights,
                    self.revoke.clone(),
                ));
                true
            }
            _ => false,
        });
        Ok(live)
    }

    pub(crate) fn add_process(&self, process: &Arc<Process>) -> Result<(), JobError> {
        let mut children = self.inner.lock()?;
        children.processes.retain(|p| p.strong_count() > 0);
        children.processes.push(Arc::downgrade(process));
        self.inner.bump();
        Ok(())
    }
}

impl Job {
    pub(crate) fn kernel(&self) -> &KernelState {
        &self.kernel
    }

    pub(crate) fn is_killed(&self) -> bool {
        self.children_lock().killed
    }

    pub(crate) fn bump(&self) {
        self.revision.send_modify(|rev| *rev += 1);
    }

    pub(crate) fn kill(&self) {
        let (jobs, processes, was_killed) = {
            let mut children = self.children_lock();
            let was_killed = children.killed;
            children.killed = true;
            (
                std::mem::take(&mut children.jobs),
                std::mem::take(&mut children.processes),
                was_killed,
            )
        };
        if !was_killed {
            self.bump();
        }
        for job in jobs.iter().filter_map(Weak::upgrade) {
            job.kill();
        }
        for process in processes.iter().filter_map(Weak::upgrade) {
            process.kill();
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Children>, JobError> {
        let children = self.children_lock();
        if children.killed {
            Err(JobError::Killed)
        } else {
            Ok(children)
        }
    }

    fn children_lock(&self) -> MutexGuard<'_, Children> {
        self.children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobError {
    Killed,
    AccessDenied,
    Revoked,
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobError::Killed => f.write_str("the job was killed"),
            JobError::AccessDenied => f.write_str("job access denied"),
            JobError::Revoked => f.write_str("job capability revoked"),
        }
    }
}

impl std::error::Error for JobError {}
