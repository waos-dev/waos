//! What `waos launch` and `waos stop` ask. A launch opens an installed app, a development install
//! or any other, in place of its instance if it runs, which ends `Replaced` (`waos::AppInstances`),
//! with the launch's arguments and the variables it alone adds, and its output going to the
//! attaches (`waos::LaunchOutputs`). Where its code is compiled first, after a compiler change, the app
//! instances say the open is `Optimizing`, and the connection hears `Compiling`. The launch is
//! answered `Launched` once the instance runs, and it runs on whoever attaches or not, until it
//! ends or is stopped; a launch whose connection closes while its code compiles, as Ctrl-C in
//! `waos run` closes it, is not started. A stop ends the app's instance running, however it was
//! opened.
//!
//! The invariant: a launched instance's end is told to its output, then the instance is taken out
//! of the list, by a task of the app instances' runtime (`waos::AppInstances`), so every attach hears
//! how it ended and the list never holds an ended instance.

use tracing::Instrument;
use waos::{OpenConfiguration, OpenError, OpenPlace, OpenStage, OpenedFor, WaOSHandle};
use waos_dev_protocol::{
    Launch, LaunchAnswer, Refusal, ServerConnection, ServerReadHalf, ServerWriteHalf, StopAnswer,
};
use waos_package::ProgramId;

use super::dev_refusal;

/// Serves a connection's `Launch`: the program started, answered `Launched`, or why not, after
/// `Compiling` where its code is compiled first.
pub(crate) async fn launch(connection: ServerConnection, launch: Launch, waos: &WaOSHandle) {
    let id = launch.id.clone();
    let (reading, mut writing) = connection.into_split();
    let span = tracing::info_span!("run", name = id.as_str());
    let launched = start(&mut writing, reading, launch, waos)
        .instrument(span)
        .await;
    let answer = match launched {
        Ok(()) => LaunchAnswer::Launched,
        Err(refusal) => {
            tracing::info!(%id, ?refusal, "a launch refused");
            LaunchAnswer::Refused(refusal)
        }
    };
    // A client gone meanwhile has nobody to tell; the program runs on.
    let _ = writing.send(&answer).await;
}

/// Opens the installed app `launch` names, telling `writing` `Compiling` while its code is
/// compiled first; not started where `reading` closes before it starts.
async fn start(
    writing: &mut ServerWriteHalf,
    reading: ServerReadHalf,
    launch: Launch,
    waos: &WaOSHandle,
) -> Result<(), Refusal> {
    let Launch {
        id,
        arguments,
        variables,
    } = launch;
    let configuration = OpenConfiguration {
        replaces_running: true,
        place: OpenPlace::AsItWas,
        arguments,
        variables,
        ..OpenConfiguration::new(OpenedFor::Development)
    };
    let apps = (waos.apps()).map_err(|shut_down| refusal_of(&id, &shut_down.into()))?;
    let launching = apps.open(&id, configuration);
    let closing = closed(reading);
    let mut starting = apps.opening();
    let mut told = false;
    tokio::pin!(launching, closing);
    loop {
        let optimizing = starting.borrow_and_update().get(&id) == Some(&OpenStage::Optimizing);
        if optimizing && !told {
            told = true;
            // A client gone meanwhile hears nothing; the launch goes on.
            let _ = writing.send(&LaunchAnswer::Compiling).await;
        }
        tokio::select! {
            launched = &mut launching => {
                return launched
                    .map(drop)
                    .map_err(|error| refusal_of(&id, &error));
            }
            () = &mut closing => {
                tracing::info!("the launch's connection closed before it started: not started");
                return Err(Refusal::new(
                    waos_dev_protocol::RefusalKind::Failed,
                    format!("{id}'s launch was abandoned"),
                ));
            }
            changed = starting.changed() => {
                if changed.is_err() {
                    return launching
                        .await
                        .map(drop)
                        .map_err(|error| refusal_of(&id, &error));
                }
            }
        }
    }
}

/// Why the launch of `id` was refused, as `error` says it did not open.
fn refusal_of(id: &ProgramId, error: &OpenError) -> Refusal {
    match error {
        OpenError::NotInstalled(_) => dev_refusal::not_installed(id),
        error => dev_refusal::cannot_load(id, error),
    }
}

/// Resolves once the other side closed. What it sends after its `Launch` is not part of the
/// protocol and is dropped.
async fn closed(mut reading: ServerReadHalf) {
    loop {
        match reading.receive::<waos_dev_protocol::Request>().await {
            Ok(Some(message)) => tracing::warn!(?message, "a message after the launch was asked"),
            Ok(None) | Err(_) => return,
        }
    }
}

/// Serves a connection's `Stop`: the instance of the app `id` ended, however it was opened, or why
/// not.
pub(crate) async fn stop(mut connection: ServerConnection, id: &ProgramId, waos: &WaOSHandle) {
    let stopped = match waos.apps() {
        Ok(apps) => apps.stop(id).await,
        Err(_) => false,
    };
    let answer = if stopped {
        StopAnswer::Stopped
    } else {
        StopAnswer::Refused(dev_refusal::not_running(id))
    };
    // A client gone meanwhile has nobody to tell.
    let _ = connection.send(&answer).await;
}
