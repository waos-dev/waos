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

use crate::env::ProcessEnv;
use crate::handles::{Handle, HandleTable};
use crate::job::{Job, Killed};

#[derive(Clone)]
pub struct Process(Arc<ProcessObject>);

pub(crate) struct ProcessObject {
    name: String,
    job: Job,
    handles: HandleTable,
    startup_handles: Vec<(String, Handle)>,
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

impl Process {
    pub(crate) fn new(job: &Job, name: &str, env: ProcessEnv) -> Result<Process, Killed> {
        let handles = HandleTable::default();
        let mut startup_handles = Vec::with_capacity(env.capabilities.len());
        for (cap_name, object) in env.capabilities {
            let handle = handles.add(object).expect("fresh handle table is open");
            startup_handles.push((cap_name, handle));
        }

        let process = Arc::new(ProcessObject {
            name: name.to_owned(),
            job: job.clone(),
            handles,
            startup_handles,
            args: env.args,
            env_vars: env.env_vars,
            state: Mutex::new(State::Initial),
            ended: watch::Sender::new(None),
        });
        job.add_process(&process)?;
        Ok(Process(process))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn handles(&self) -> &HandleTable {
        &self.0.handles
    }

    /// Returns the kernel `Handle` registered under `name` at startup.
    pub fn capability_handle(&self, name: &str) -> Option<Handle> {
        self.0
            .startup_handles
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, h)| *h)
    }

    /// Resolves a named startup capability from `handles()` as `Arc<T>`.
    pub fn capability<T: ?Sized + Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        let handle = self.capability_handle(name)?;
        self.0.handles.get::<T>(handle).ok()
    }

    /// Resolves all startup capabilities matching `T` from `handles()` in grant order.
    pub fn capabilities_of<T: ?Sized + Send + Sync + 'static>(&self) -> Vec<(String, Arc<T>)> {
        self.0
            .startup_handles
            .iter()
            .filter_map(|(name, handle)| {
                self.0
                    .handles
                    .get::<T>(*handle)
                    .ok()
                    .map(|typed| (name.clone(), typed))
            })
            .collect()
    }

    pub fn args(&self) -> &[String] {
        &self.0.args
    }

    pub fn env_vars(&self) -> &[(String, String)] {
        &self.0.env_vars
    }

    pub fn start(
        &self,
        main: impl Future<Output = Result<i64, String>> + Send + 'static,
    ) -> Result<(), StartError> {
        let mut state = self.0.state_lock();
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
            process: self.0.clone(),
            status: ExitStatus::Killed,
        };
        let handle = self.0.job.runtime().spawn(task);
        *state = State::Running(handle.abort_handle());
        Ok(())
    }

    pub async fn wait(&self) -> ExitStatus {
        let mut rx = self.0.ended.subscribe();
        let ended = rx.wait_for(Option::is_some).await.expect("sender alive");
        ended.clone().expect("waited for end")
    }

    pub fn kill(&self) {
        self.0.kill();
    }
}

impl ProcessObject {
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
        self.ended.send_if_modified(|ended| {
            let first = ended.is_none();
            if first {
                *ended = Some(status);
            }
            first
        });
    }

    fn state_lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct ProcessTask {
    main: Option<Pin<Box<dyn Future<Output = ExitStatus> + Send>>>,
    process: Arc<ProcessObject>,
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
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Started => f.write_str("process already started"),
            StartError::Ended => f.write_str("process already ended"),
        }
    }
}

impl std::error::Error for StartError {}
