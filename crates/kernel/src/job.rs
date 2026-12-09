//! Hierarchical jobs: killing a job cascades to every child job and process.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use tokio::runtime::Handle;

use crate::env::ProcessEnv;
use crate::process::{Process, ProcessObject};

#[derive(Clone)]
pub struct Job(Arc<JobObject>);

pub(crate) struct JobObject {
    _parent: Option<Job>,
    runtime: Handle,
    children: Mutex<Children>,
}

#[derive(Default)]
struct Children {
    killed: bool,
    jobs: Vec<Weak<JobObject>>,
    processes: Vec<Weak<ProcessObject>>,
}

impl Job {
    pub(crate) fn root(runtime: Handle) -> Job {
        Job(Arc::new(JobObject {
            _parent: None,
            runtime,
            children: Mutex::default(),
        }))
    }

    pub(crate) fn runtime(&self) -> &Handle {
        &self.0.runtime
    }

    pub fn create_child(&self) -> Result<Job, Killed> {
        let mut children = self.0.lock()?;
        let job = Job(Arc::new(JobObject {
            _parent: Some(self.clone()),
            runtime: self.0.runtime.clone(),
            children: Mutex::default(),
        }));
        children.jobs.retain(|j| j.strong_count() > 0);
        children.jobs.push(Arc::downgrade(&job.0));
        Ok(job)
    }

    pub fn create_process(&self, name: &str, env: ProcessEnv) -> Result<Process, Killed> {
        Process::new(self, name, env)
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
            Job(job).kill();
        }
        for process in processes.iter().filter_map(Weak::upgrade) {
            process.kill();
        }
    }

    pub(crate) fn add_process(&self, process: &Arc<ProcessObject>) -> Result<(), Killed> {
        let mut children = self.0.lock()?;
        children.processes.retain(|p| p.strong_count() > 0);
        children.processes.push(Arc::downgrade(process));
        Ok(())
    }
}

impl JobObject {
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
