//! The programs recording now, and with what, as the engine's indicator of who records tells them
//! ([`RecordingIndicator`], each change posted to the main thread in the order told): what the
//! library shows in every layout, so its user sees which program uses the microphone or the
//! camera, where the system shows only that WaOS does.
//!
//! The invariant: a program is listed with a device from the moment the engine says it records
//! with it until it says it stopped, which it says once, its end among the ways, so nothing here
//! watches the programs.

use waft::{App, Context, Entity};
use waos::WaOSHandle;
use waos_engine::{AppInstance, RecordingDevice, ShellRecordingIndicator};
use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use crate::logic::program_name::program_name;
use waos_program_window::{AppEntity, serve_on_main_thread};

/// The app's indicator of who records, as the engine reaches it from any thread: each change is
/// posted to the recordings on the main thread, in the order told.
pub(crate) struct RecordingIndicator(ThreadBound<AppEntity<Recordings>>);

impl RecordingIndicator {
    /// The indicator, and its changes, which [`Recordings::listen`] takes on the main thread.
    pub(crate) fn new() -> (RecordingIndicator, ThreadBoundCalls<AppEntity<Recordings>>) {
        let (recordings, changes) = ThreadBound::new();
        (RecordingIndicator(recordings), changes)
    }
}

pub(crate) struct Recordings {
    /// The programs recording, each with what and with its name as its user knows it, in the
    /// order they began.
    recording: Vec<Recording>,
    /// Where an installed program's name is read.
    waos: WaOSHandle,
}

impl Recordings {
    /// The programs recording, which follow each change arriving on `changes`; an installed
    /// program's name is read from `waos`.
    pub(crate) fn listen(
        app: &mut App,
        changes: ThreadBoundCalls<AppEntity<Recordings>>,
        waos: WaOSHandle,
    ) -> Entity<Recordings> {
        let recordings = app.new_entity(|_| Recordings {
            recording: Vec::new(),
            waos,
        });
        serve_on_main_thread(app, changes, AppEntity::new(app, recordings.clone()));
        recordings
    }

    /// The names of the programs recording with `device` now, in the order they began.
    pub(crate) fn names(&self, device: RecordingDevice) -> Vec<String> {
        self.recording
            .iter()
            .filter(|recording| recording.device == device)
            .map(|recording| recording.name.clone())
            .collect()
    }

    fn changed(
        &mut self,
        program: AppInstance,
        device: RecordingDevice,
        recording: bool,
        cx: &mut Context<Recordings>,
    ) {
        tracing::info!(
            program = program.name(),
            ?device,
            recording,
            "a program's recording"
        );
        self.recording
            .retain(|listed| listed.program != program || listed.device != device);
        if recording {
            let name = program_name(&program, |id| self.waos.packages().ok()?.get(id));
            self.recording.push(Recording {
                program,
                device,
                name,
            });
        }
        cx.notify();
    }
}

/// A program recording with a device.
struct Recording {
    program: AppInstance,
    device: RecordingDevice,
    /// The program's name as its user knows it.
    name: String,
}

impl ShellRecordingIndicator for RecordingIndicator {
    fn recording_changed(&self, program: &AppInstance, device: RecordingDevice, recording: bool) {
        let name = program.name().to_owned();
        let program = program.clone();
        let posted = self.0.post(move |recordings| {
            recordings.update(|recordings, cx| recordings.changed(program, device, recording, cx));
        });
        if posted.is_err() {
            tracing::info!(
                program = name,
                ?device,
                recording,
                "WaOS is quitting: not shown"
            );
        }
    }
}

/// The recordings as an indicator of the test's own tells them, as the engine does, on a desktop's
/// shell of the tests' own (`state::test_shell`), drawing nothing: what the engine tells is its
/// own tests'.
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::state::test_shell::{Environment, TestShell};
    use crate::state::test_system::Lines;

    const FOREVER: &str = "dev.example.forever";

    #[test]
    fn an_app_is_listed_by_its_name_with_a_device_while_it_records_with_it() {
        let mut desktop = TestShell::start(Environment::desktop());
        let output = Arc::new(Lines::default());
        let forever = desktop.run_as(waos_test_programs::FOREVER, FOREVER, "Forever", &output);
        let (indicator, changes) = RecordingIndicator::new();
        let recordings =
            Recordings::listen(&mut desktop.shell.app(), changes, desktop.waos.clone());
        let names = |desktop: &TestShell, device| {
            desktop.read(&recordings, |recordings| recordings.names(device))
        };

        indicator.recording_changed(&forever, RecordingDevice::Microphone, true);
        desktop.run_until("forever listed", |desktop| {
            names(desktop, RecordingDevice::Microphone) == ["Forever"]
        });
        assert_eq!(
            names(&desktop, RecordingDevice::Camera),
            Vec::<String>::new()
        );

        indicator.recording_changed(&forever, RecordingDevice::Microphone, false);
        desktop.run_until("forever gone", |desktop| {
            names(desktop, RecordingDevice::Microphone).is_empty()
        });
        forever.stop();
    }
}
