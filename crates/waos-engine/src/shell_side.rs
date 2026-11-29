//! What the engine makes of its shell for the apps it runs ([`ShellSide`]): the shell itself, the
//! compositor apps' layers are made on, what their pictures are kept in and the adapter they draw
//! on, both chosen from what the compositor shows, the screenshots of their views, the screens'
//! refreshes their frames wait on, and the thread following the screens the shell reports. The
//! engine makes one with no shell as it starts, as a Linux with no desktop has none, and one
//! when it is handed its shell.
//!
//! The invariant: a run takes the side the engine has as it starts and keeps it for its life, so
//! an app started before the shell runs with none, and every part of one side is chosen from the
//! same shell.

use std::sync::Arc;

use anyhow::Result;

use crate::BufferKind;
use crate::gpu::{GpuInstance, ProgramsAdapter};
use crate::menus::MenuPlaces;
use crate::part::ShellPart;
use crate::reports::{self, Reports};
use crate::running::Programs;
use crate::screens::Screens;
use crate::screenshots::Screenshots;
use crate::shell::{AcceptedBuffers, Shell};
use crate::views::ScreenRefreshes;
use crate::views::host::Compositor;

/// The engine's shell, or none, and what is chosen from it for every app run while it holds it.
pub(crate) struct ShellSide {
    /// The shell, kept once and reached through by every app; none before it is set.
    pub(crate) shell: Option<Arc<Shell>>,
    /// The system's compositor as apps reach it, where the shell has one.
    pub(crate) compositor: Option<Compositor>,
    /// What apps' pictures are kept in.
    pub(crate) hardware_buffers: BufferKind,
    /// The adapter apps draw on.
    pub(crate) programs_adapter: ProgramsAdapter,
    /// What draws the screenshots of every app's views, on the engine's GPU instance.
    pub(crate) screenshots: Arc<Screenshots>,
    /// The screens' refreshes asked of the shell and not come yet, and the last each had.
    pub(crate) refreshes: ScreenRefreshes,
    /// The thread following the screens the shell reports, which ends with this side; none with
    /// no shell.
    _reports: Option<Reports>,
}

impl ShellSide {
    /// The side of an engine with no shell: no compositor, no refreshes, and pictures kept as a
    /// headless WaOS keeps them.
    pub(crate) fn none(gpu: &GpuInstance, screens: &Screens, programs: &Programs) -> ShellSide {
        let (programs_adapter, hardware_buffers) = drawing(gpu, None);
        ShellSide {
            shell: None,
            compositor: None,
            hardware_buffers,
            programs_adapter,
            screenshots: Arc::new(Screenshots::new(Arc::clone(gpu), hardware_buffers)),
            refreshes: ScreenRefreshes::new(None, screens.clone(), programs.clone()),
            _reports: None,
        }
    }

    /// The side of an engine whose shell is `shell`, the screens it reports followed into
    /// `screens` from now on.
    pub(crate) fn of(
        shell: Arc<Shell>,
        gpu: &GpuInstance,
        screens: &Screens,
        programs: &Programs,
    ) -> Result<ShellSide> {
        let accepted = shell
            .compositor
            .as_ref()
            .map(|compositor| compositor.accepted_buffers());
        tracing::info!(?accepted, "what the shell's compositor shows");
        let (programs_adapter, hardware_buffers) = drawing(gpu, accepted.as_ref());
        let compositor = ShellPart::of(&shell, |shell| shell.compositor.as_deref())
            .zip(accepted)
            .map(|(shell, accepted)| {
                let formats = crate::hardware_buffers::shown_formats(&accepted, hardware_buffers);
                Compositor::new(shell, formats)
            });
        let vsync = ShellPart::of(&shell, |shell| Some(&*shell.vsync));
        let reports = reports::follow_shell(&shell, screens.clone())?;
        Ok(ShellSide {
            compositor,
            hardware_buffers,
            programs_adapter,
            screenshots: Arc::new(Screenshots::new(Arc::clone(gpu), hardware_buffers)),
            refreshes: ScreenRefreshes::new(vsync, screens.clone(), programs.clone()),
            shell: Some(shell),
            _reports: Some(reports),
        })
    }

    /// The shell's places for an app's menus; none with no shell.
    pub(crate) fn menus(&self) -> MenuPlaces {
        (self.shell.as_ref()).map_or_else(MenuPlaces::none, MenuPlaces::of)
    }
}

/// The adapter apps draw on and what their pictures are kept in, as a compositor that shows
/// `accepted` takes them, or none.
fn drawing(gpu: &GpuInstance, accepted: Option<&AcceptedBuffers>) -> (ProgramsAdapter, BufferKind) {
    let programs_adapter = ProgramsAdapter::new(accepted.and_then(AcceptedBuffers::gpu));
    let hardware_buffers = crate::os::buffer_kind(gpu, accepted, &programs_adapter);
    tracing::info!(?hardware_buffers, "what programs' pictures are kept in");
    (programs_adapter, hardware_buffers)
}
