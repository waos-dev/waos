//! A process as it runs: an instance of a command's component, in a store of its own, on a
//! thread of its own with a single-threaded tokio runtime, as a worker runs, from its start to its
//! end, under its program's span and counted among its program's instances.
//!
//! The invariant: the process's store lives on its thread alone, and the thread gives its place
//! among the program's instances back only once the store and the process's workers are gone, so
//! a program told it has nothing left running has no process running. The thread ends the process
//! when its `wasi:cli/run` returns, when a signal ends it, and when its program ends, whoever
//! holds its `Process`.

use std::sync::Arc;
use std::thread;

use futures::channel::oneshot::{self, Canceled};
use tokio::sync::watch;
use waos_capabilities::ExitStatus;

use super::instances::ProgramInstances;
use super::store;
use crate::bindings::wasdk::platform::processes::{ProcessSignal, StartError};
use crate::processes::{Process, ProcessControl, ProcessStart, ended_by, ended_of};
use crate::targets;
use crate::workers::{InstanceKind, WorkerPlace};

/// Whether the process's code was linked and instantiated, which its start answers.
pub(super) type Started = oneshot::Sender<Result<(), StartError>>;

/// Starts a process of `instances`' program as `start` says, on a thread of its own; resolves
/// once its code is instantiated and about to run, or with why it did not start.
pub(crate) fn start_process(
    instances: &Arc<ProgramInstances>,
    start: ProcessStart,
) -> impl Future<Output = Result<Process, StartError>> + Send + 'static + use<> {
    let spawned = spawn(instances, start);
    async move {
        let (started, process) = spawned?;
        match started.await {
            Ok(Ok(())) => Ok(process),
            Ok(Err(refused)) => Err(refused),
            Err(Canceled) => Err(StartError::Failed(
                "the process ended before it started".to_owned(),
            )),
        }
    }
}

/// The process's thread, started: what says whether it started, and the process.
fn spawn(
    instances: &Arc<ProgramInstances>,
    start: ProcessStart,
) -> Result<(oneshot::Receiver<Result<(), StartError>>, Process), StartError> {
    let program = &instances.program.0.workers;
    let place = program
        .admit_one(InstanceKind::Process)
        .map_err(StartError::Failed)?;
    let (stop, stopped) = watch::channel(false);
    let (end, signaled) = oneshot::channel();
    let (tell_started, started) = oneshot::channel();
    let (tell_ended, ended) = oneshot::channel();
    let control = Arc::new(ProcessControl::new(stop, end, instances.engine.weak()));
    let thread_name = format!("process {} of {}", start.name, instances.name);
    let starter = Arc::clone(instances);
    thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let run = ProcessRun {
                start,
                stopped,
                signaled,
                started: tell_started,
            };
            // Nobody waiting for the end is not an error.
            let _ = tell_ended.send(run_on_this_thread(&starter, run, place));
        })
        .map_err(|error| StartError::Failed(format!("no thread for the process: {error}")))?;
    Ok((started, Process::new(ended_of(ended), control)))
}

/// What one process's run is given.
struct ProcessRun {
    start: ProcessStart,
    /// Its stop, which its instances read.
    stopped: watch::Receiver<bool>,
    /// The signal that ends it.
    signaled: oneshot::Receiver<ProcessSignal>,
    started: Started,
}

/// Runs the process to its end on this thread, under its program's span, reporting into the
/// program's activity while it is polled, until its run returns, a signal ends it or its program
/// ends; then ends its workers, and gives `place` back, the store gone.
fn run_on_this_thread(
    starter: &Arc<ProgramInstances>,
    run: ProcessRun,
    place: WorkerPlace,
) -> ExitStatus {
    let program = &starter.program;
    let span = tracing::info_span!(
        target: targets::PROGRAM,
        parent: &program.0.span,
        "process",
        command = %run.start.name
    );
    let _entered = span.enter();
    let ProcessRun {
        start,
        stopped,
        signaled,
        started,
    } = run;
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = started.send(Err(StartError::Failed(format!(
                "no runtime for the process: {error}"
            ))));
            return ExitStatus::Unknown;
        }
    };
    let workers = program.0.workers.within();
    let instances = match store::process_instances(starter, start, stopped, workers.clone()) {
        Ok(instances) => Arc::new(instances),
        Err(error) => {
            let _ = started.send(Err(StartError::NotACommand(format!("{error:#}"))));
            return ExitStatus::Unknown;
        }
    };
    let program_ending = program.0.workers.ending();
    let end = runtime.block_on(async {
        let run = program
            .0
            .activity
            .watch(store::run_process(&instances, started), &instances.runnable);
        let end = tokio::select! {
            end = run => end,
            Ok(signal) = signaled => ended_by(signal),
            () = program_ending => ended_by(ProcessSignal::Kill),
        };
        workers.end_all().await;
        end
    });
    drop(instances);
    drop(place);
    end
}
