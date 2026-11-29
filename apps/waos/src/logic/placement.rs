//! Where the programs' view requests go when they go to windows of WaOS's own, on a desktop and
//! on Android, where each is a task: each posted to the windows on the main thread, with the
//! program's name and icon as the store has them, with its identity where it has one
//! (`program_faces`), which ask Waft for a window for it (`waos-program-window`'s
//! `ViewWindows`). The engine asks from the program's thread and wants its answer at once, so a
//! request taken is answered later, there, with the view or the failure.
//!
//! The invariant: a request is taken only once it is posted to the main thread, so every `Ok` is
//! followed by exactly one answer while the app runs; once the main thread serves no more, every
//! request is refused.

use waos_engine::bindings::wasdk::platform::views::ViewError;
use waos_engine::{AppInstance, ViewPlacement, ViewRequest};
use waos_program_window::{AppEntity, ViewWindows, WindowRequest};
use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use super::program_faces::ProgramFaces;

/// WaOS's own windows on the main thread, as any thread reaches them.
pub(crate) type WindowsOnMainThread = AppEntity<ViewWindows<AppInstance>>;

/// The placement in WaOS's own windows, as the engine reaches it: every request is posted to the
/// windows on the main thread.
pub(crate) struct WaosWindows {
    windows: ThreadBound<WindowsOnMainThread>,
    /// The programs' names, icons and identities.
    faces: ProgramFaces,
}

impl WaosWindows {
    /// The placement, showing the programs as `faces` says, and its requests, which the windows
    /// take on the main thread (`ViewWindows::listen`).
    pub(crate) fn new(faces: ProgramFaces) -> (WaosWindows, ThreadBoundCalls<WindowsOnMainThread>) {
        let (windows, requests) = ThreadBound::new();
        (WaosWindows { windows, faces }, requests)
    }
}

impl ViewPlacement for WaosWindows {
    fn view_requested(&self, program: &AppInstance, request: ViewRequest) -> Result<(), ViewError> {
        let title = request.config.title.clone();
        let asked = WindowRequest {
            program: program.clone(),
            request,
            face: self.faces.face(program.name()),
        };
        let posted = self.windows.post(move |windows| {
            windows.update(|windows, cx| windows.ask_for_window(asked, cx));
        });
        match posted {
            Ok(()) => {
                tracing::info!(program = program.name(), title, "a window was asked for");
                Ok(())
            }
            Err(_) => Err(ViewError::Failed("WaOS is quitting".to_owned())),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    /// A WaOS with nothing installed, kept in memory, its apps' folders in `folder` and its tasks
    /// on `runtime`, for a test whose apps run on an engine of the test's own.
    pub(crate) fn nothing_installed(folder: &Path, runtime: tokio::runtime::Handle) -> waos::WaOS {
        let setup = waos::testing::Setup::in_memory(folder, Vec::new(), runtime);
        waos::testing::start(setup, waos_engine::Device::default())
    }
}
