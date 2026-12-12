//! Process execution, drop ordering, and handle cleanup on exit.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};

use futures::FutureExt;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::env::{Namespace, ProcessEnv};
use crate::handles::HandleTable;
use crate::job::{Job, JobError, JobHandle, JobRights};
use crate::revoke::RevokeToken;

/// Unique identifier for a `Process` within its `Kernel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcessId(u64);

impl ProcessId {
    pub(crate) fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ProcessId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pid-{}", self.0)
    }
}

/// Rights held on a `ProcessHandle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessRights {
    pub inspect: bool,
    pub start: bool,
    pub kill: bool,
}

impl ProcessRights {
    pub const ALL: Self = Self {
        inspect: true,
        start: true,
        kill: true,
    };

    pub const INSPECT: Self = Self {
        inspect: true,
        start: false,
        kill: false,
    };

    pub const INSPECT_AND_KILL: Self = Self {
        inspect: true,
        start: false,
        kill: true,
    };

    pub(crate) fn from_job_rights(rights: JobRights) -> Self {
        Self {
            inspect: rights.inspect,
            start: rights.manage,
            kill: rights.kill,
        }
    }

    fn to_job_rights(self) -> JobRights {
        JobRights {
            inspect: self.inspect,
            manage: self.start,
            kill: self.kill,
        }
    }
}

/// Rights-checked, live-revocable capability handle to a `Process`.
#[derive(Clone)]
pub struct ProcessHandle {
    inner: Arc<Process>,
    rights: ProcessRights,
    revoke: RevokeToken,
}

pub(crate) struct Process {
    id: ProcessId,
    name: String,
    identity: String,
    job: Arc<Job>,
    handles: Arc<HandleTable>,
    namespace: Namespace,
    args: Vec<String>,
    env_vars: Vec<(String, String)>,
    state: Mutex<State>,
    ended: watch::Sender<Option<ExitStatus>>,
}

enum State {
    Initial,
    Running(AbortHandle),
    Dead,
}

impl ProcessHandle {
    pub(crate) fn new(
        job: &JobHandle,
        name: &str,
        env: ProcessEnv,
    ) -> Result<ProcessHandle, JobError> {
        let handles = Arc::new(HandleTable::default());
        let namespace = Namespace::install(env.entries, handles.clone());
        let id = job.inner().kernel().alloc_process_id();

        let identity = env.identity.unwrap_or_else(|| name.to_owned());
        let process = Arc::new(Process {
            id,
            name: name.to_owned(),
            identity,
            job: job.inner().clone(),
            handles,
            namespace,
            args: env.args,
            env_vars: env.env_vars,
            state: Mutex::new(State::Initial),
            ended: watch::Sender::new(None),
        });
        job.add_process(&process)?;
        Ok(ProcessHandle::from_inner(
            process,
            ProcessRights::from_job_rights(job.rights()),
            job.revoke_token().clone(),
        ))
    }

    pub(crate) fn from_inner(
        inner: Arc<Process>,
        rights: ProcessRights,
        revoke: RevokeToken,
    ) -> Self {
        Self {
            inner,
            rights,
            revoke,
        }
    }

    pub fn id(&self) -> ProcessId {
        self.inner.id
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// Unforgeable security identity of the program running in this process (e.g. canonical
    /// package ID), distinct from the parent-chosen diagnostic `name`.
    pub fn identity(&self) -> &str {
        &self.inner.identity
    }

    pub fn rights(&self) -> ProcessRights {
        self.rights
    }

    /// Returns a `JobHandle` for this process's job, monotonically bounded by this handle's rights.
    pub fn job(&self) -> JobHandle {
        JobHandle::from_inner(
            self.inner.job.clone(),
            self.rights.to_job_rights(),
            self.revoke.clone(),
        )
    }

    pub fn handles(&self) -> &HandleTable {
        &self.inner.handles
    }

    pub fn namespace(&self) -> &Namespace {
        &self.inner.namespace
    }

    pub fn args(&self) -> &[String] {
        &self.inner.args
    }

    pub fn env_vars(&self) -> &[(String, String)] {
        &self.inner.env_vars
    }

    /// Non-blocking snapshot of the process's exit status (`None` while still alive).
    pub fn status(&self) -> Option<ExitStatus> {
        self.inner.ended.borrow().clone()
    }

    pub fn is_alive(&self) -> bool {
        self.inner.is_alive()
    }

    pub fn start(
        &self,
        main: impl Future<Output = Result<i64, String>> + Send + 'static,
    ) -> Result<(), StartError> {
        if self.revoke.is_revoked() {
            return Err(StartError::Revoked);
        }
        if !self.rights.start {
            return Err(StartError::AccessDenied);
        }
        let mut state = self.inner.state_lock();
        match *state {
            State::Initial => {}
            State::Running(_) => return Err(StartError::Started),
            State::Dead => return Err(StartError::Ended),
        }
        let main = AssertUnwindSafe(main)
            .catch_unwind()
            .map(|ended| match ended {
                Ok(Ok(code)) => ExitStatus::Exited(code),
                Ok(Err(reason)) => ExitStatus::Crashed(reason),
                Err(panic) => ExitStatus::Crashed(panic_message(panic)),
            });
        let task = ProcessTask {
            main: Some(Box::pin(main)),
            process: self.inner.clone(),
            status: ExitStatus::Killed,
        };
        let handle = self.inner.job.kernel().runtime().spawn(task);
        *state = State::Running(handle.abort_handle());
        Ok(())
    }

    pub async fn wait(&self) -> ExitStatus {
        let mut rx = self.inner.ended.subscribe();
        let ended = rx.wait_for(Option::is_some).await.expect("sender alive");
        ended.clone().expect("waited for end")
    }

    pub fn kill(&self) -> Result<(), JobError> {
        if self.revoke.is_revoked() {
            return Err(JobError::Revoked);
        }
        if !self.rights.kill {
            return Err(JobError::AccessDenied);
        }
        self.inner.kill();
        Ok(())
    }
}

impl Process {
    pub(crate) fn is_alive(&self) -> bool {
        self.ended.borrow().is_none()
    }

    pub(crate) fn kill(&self) {
        let task = {
            let mut state = self.state_lock();
            match &*state {
                State::Running(task) => task.clone(),
                State::Initial => {
                    *state = State::Dead;
                    drop(state);
                    self.end(ExitStatus::Killed);
                    return;
                }
                State::Dead => return,
            }
        };
        task.abort();
    }

    fn end(&self, status: ExitStatus) {
        self.handles.close_all();
        let mut transitioned = false;
        self.ended.send_if_modified(|ended| {
            let first = ended.is_none();
            if first {
                *ended = Some(status);
                transitioned = true;
            }
            first
        });
        if transitioned {
            self.job.bump();
        }
    }

    fn state_lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct ProcessTask {
    main: Option<Pin<Box<dyn Future<Output = ExitStatus> + Send>>>,
    process: Arc<Process>,
    status: ExitStatus,
}

impl Future for ProcessTask {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Some(main) = self.main.as_mut() else {
            return Poll::Ready(());
        };
        let status = std::task::ready!(main.as_mut().poll(cx));
        self.status = status;
        Poll::Ready(())
    }
}

impl Drop for ProcessTask {
    fn drop(&mut self) {
        let main = self.main.take();
        let _ = std::panic::catch_unwind(AssertUnwindSafe(move || drop(main)));
        let status = std::mem::replace(&mut self.status, ExitStatus::Killed);
        self.process.end(status);
    }
}

fn panic_message(panic: Box<dyn Any + Send>) -> String {
    match panic.downcast::<String>() {
        Ok(msg) => *msg,
        Err(panic) => match panic.downcast::<&str>() {
            Ok(msg) => (*msg).to_owned(),
            Err(_) => "process panicked".to_owned(),
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    Exited(i64),
    Killed,
    Crashed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    Started,
    Ended,
    AccessDenied,
    Revoked,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Started => f.write_str("process already started"),
            StartError::Ended => f.write_str("process already ended"),
            StartError::AccessDenied => f.write_str("process start access denied"),
            StartError::Revoked => f.write_str("process capability revoked"),
        }
    }
}

impl std::error::Error for StartError {}
