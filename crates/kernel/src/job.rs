//! Hierarchical jobs: killing a job cascades to every child job and process.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use tokio::runtime::Handle;

use crate::env::ProcessEnv;
use crate::process::{Process, ProcessHandle};

#[derive(Clone)]
pub struct JobHandle(Arc<Job>);

pub(crate) struct Job {
    _parent: Option<JobHandle>,
    runtime: Handle,
    children: Mutex<Children>,
}

#[derive(Default)]
struct Children {
    killed: bool,
    jobs: Vec<Weak<Job>>,
    processes: Vec<Weak<Process>>,
}

impl JobHandle {
    pub(crate) fn root(runtime: Handle) -> JobHandle {
        JobHandle(Arc::new(Job {
            _parent: None,
            runtime,
            children: Mutex::default(),
        }))
    }

    pub(crate) fn runtime(&self) -> &Handle {
        &self.0.runtime
    }

    pub fn create_child(&self) -> Result<JobHandle, Killed> {
        let mut children = self.0.lock()?;
        let job = JobHandle(Arc::new(Job {
            _parent: Some(self.clone()),
            runtime: self.0.runtime.clone(),
            children: Mutex::default(),
        }));
        children.jobs.retain(|j| j.strong_count() > 0);
        children.jobs.push(Arc::downgrade(&job.0));
        Ok(job)
    }

    pub fn create_process(&self, name: &str, env: ProcessEnv) -> Result<ProcessHandle, Killed> {
        ProcessHandle::new(self, name, env)
    }

    pub fn kill(&self) {
        let (jobs, processes) = {
            let mut children = self.0.children_lock();
            children.killed = true;
            (
                std::mem::take(&mut children.jobs),
                std::mem::take(&mut children.processes),
            )
        };
        for job in jobs.iter().filter_map(Weak::upgrade) {
            JobHandle(job).kill();
        }
        for process in processes.iter().filter_map(Weak::upgrade) {
            process.kill();
        }
    }

    pub(crate) fn add_process(&self, process: &Arc<Process>) -> Result<(), Killed> {
        let mut children = self.0.lock()?;
        children.processes.retain(|p| p.strong_count() > 0);
        children.processes.push(Arc::downgrade(process));
        Ok(())
    }
}

impl Job {
    fn lock(&self) -> Result<MutexGuard<'_, Children>, Killed> {
        let children = self.children_lock();
        if children.killed {
            Err(Killed)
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
pub struct Killed;

impl fmt::Display for Killed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the job was killed")
    }
}

impl std::error::Error for Killed {}
