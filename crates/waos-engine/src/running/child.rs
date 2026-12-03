//! A child: a process another process starts, through `processes.start`, an instance of a
//! command's code in a store of its own, on a thread of its own as every process runs, acting for
//! its parent's app and under its parent's span.
//!
//! The invariant: a child's place among its parent's workers and children is held until its store,
//! its workers and its own children are gone, so a parent told it has nothing left running has no
//! child running. Its instances are made from its parent's, with only what its parent added
//! (`ProcessInstances::of_child`).

use std::sync::Arc;
use std::thread;

use futures::channel::oneshot::{self, Canceled};
use wasmtime::component::Component;

use super::instances::ProcessInstances;
use super::{ExitStatus, Process, store};
use crate::bindings::wasdk::platform::processes::StartError;
use crate::files::HandedFiles;
use crate::machines::Machine;
use crate::source_lines::ComponentFile;
use crate::targets;
use crate::wasi::StandardInput;
use crate::workers::InstanceKind;
use waos_capabilities::ProgramOutput;

/// What a child is started with: its code and what its parent added.
pub(crate) struct ChildStart {
    pub(crate) component: Component,
    /// Its file's name without the extension: its first argument, and what names it in the log.
    pub(crate) name: String,
    /// Its file, which a failure is located in.
    pub(crate) file: ComponentFile,
    pub(crate) arguments: Vec<String>,
    pub(crate) variables: Vec<(String, String)>,
    pub(crate) working_directory: Option<String>,
    pub(crate) inherited: Inherited,
    pub(crate) folders: HandedFiles,
    pub(crate) machines: Vec<Machine>,
    pub(crate) input: StandardInput,
    /// Where what it writes to its output and errors goes: pipes its parent reads.
    pub(crate) output: Arc<dyn ProgramOutput>,
}

/// Which kinds of its parent's things a child is given whole, each by a call of its own, as
/// `fdio_spawn`'s flags give them: each as its parent holds it now and later, but the variables,
/// which are those its parent reads as it starts, as `environ` is copied.
#[derive(Clone, Copy, Default)]
pub(crate) struct Inherited {
    /// Every folder its parent sees (`CLONE_NAMESPACE`).
    pub(crate) folders: bool,
    /// Its parent's variables (`CLONE_ENVIRON`).
    pub(crate) variables: bool,
    /// The permissions the user gave the app.
    pub(crate) grants: bool,
    /// The machines its parent holds.
    pub(crate) machines: bool,
}

/// Whether the child's code was linked and instantiated, which its start answers.
pub(super) type Started = oneshot::Sender<Result<(), StartError>>;

/// Starts a child of the process `parent` is made from, as `start` says, on a thread of its own;
/// resolves once its code is instantiated and about to run, or with why it did not start.
pub(crate) fn start_child(
    parent: &Arc<ProcessInstances>,
    start: ChildStart,
) -> impl Future<Output = Result<Process, StartError>> + Send + 'static + use<> {
    let spawned = spawn(parent, start);
    async move {
        let (started, child) = spawned?;
        match started.await {
            Ok(Ok(())) => Ok(child),
            Ok(Err(refused)) => Err(refused),
            Err(Canceled) => Err(StartError::Failed(
                "the process ended before it started".to_owned(),
            )),
        }
    }
}

/// The child's thread, started: what says whether it started, and the child.
fn spawn(
    parent: &Arc<ProcessInstances>,
    start: ChildStart,
) -> Result<(oneshot::Receiver<Result<(), StartError>>, Process), StartError> {
    let starter = &parent.process;
    let place = starter
        .workers()
        .admit_one(InstanceKind::Process)
        .map_err(StartError::Failed)?;
    let span = tracing::info_span!(
        target: targets::PROGRAM,
        parent: &starter.0.span,
        "process",
        command = %start.name
    );
    let (child, ends) = Process::new(
        Arc::clone(&starter.0.app),
        &start.name,
        Some(starter.clone()),
        starter.workers().within(),
        span,
        start.folders.clone(),
    );
    let (tell_started, started) = oneshot::channel();
    let thread_name = format!("process {} of {}", start.name, starter.name());
    let (parent, on_thread) = (Arc::clone(parent), child.clone());
    thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let end = match store::child_instances(&parent, start, on_thread.clone()) {
                Ok(instances) => {
                    let instances = Arc::new(instances);
                    let run = store::run_child(&instances, tell_started);
                    on_thread.run_to_its_end(run, ends.asked)
                }
                Err(error) => {
                    let _ = tell_started.send(Err(StartError::NotACommand(format!("{error:#}"))));
                    ExitStatus::Failed(Arc::new(error.into()))
                }
            };
            drop(place);
            // Nobody waiting for the end is not an error.
            let _ = ends.told.send(end);
        })
        .map_err(|error| StartError::Failed(format!("no thread for the process: {error}")))?;
    Ok((started, child))
}
