//! How the apps' pictures reach the shell's compositor ([`CompositorConfig`]), chosen once from
//! the buffers the compositor shows, as wgpu configures a surface for what it presents to: what
//! the pictures are kept in, the adapter apps draw on, the formats their layers are made in, and
//! what draws the screenshots of their views. With no compositor, as with no shell, the pictures
//! are kept as a headless WaOS keeps them.
//!
//! The invariant: a run's compositor is made of its own shell's part with these formats
//! ([`CompositorConfig::compositor`]), so an app whose shell has no compositor reaches none,
//! whatever was chosen for another shell.

use std::sync::Arc;

use crate::BufferKind;
use crate::bindings::wasdk::platform::hardware_buffers::HardwareBufferFormat;
use crate::gpu::{GpuInstance, ProgramsAdapter};
use crate::part::ShellPart;
use crate::screenshots::Screenshots;
use crate::shell::{AcceptedBuffers, Shell};
use crate::views::host::Compositor;

/// How the apps' pictures reach the shell's compositor, chosen from what it shows.
pub(crate) struct CompositorConfig {
    /// What apps' pictures are kept in.
    pub(crate) hardware_buffers: BufferKind,
    /// The adapter apps draw on.
    pub(crate) programs_adapter: ProgramsAdapter,
    /// The formats the compositor shows of what pictures are kept in; none with no compositor.
    accepted_formats: Arc<[HardwareBufferFormat]>,
    /// What draws the screenshots of every app's views, on the engine's GPU instance.
    pub(crate) screenshots: Arc<Screenshots>,
}

impl CompositorConfig {
    /// The configuration where there is no compositor: pictures kept as a headless WaOS keeps
    /// them.
    pub(crate) fn none(gpu: &GpuInstance) -> CompositorConfig {
        CompositorConfig::showing(gpu, None)
    }

    /// The configuration for `shell`'s compositor, as it says what it shows; [`none`](Self::none)'s
    /// where it has none.
    pub(crate) fn of(shell: &Shell, gpu: &GpuInstance) -> CompositorConfig {
        let accepted = (shell.compositor.as_ref()).map(|compositor| compositor.accepted_buffers());
        tracing::info!(?accepted, "what the shell's compositor shows");
        CompositorConfig::showing(gpu, accepted.as_ref())
    }

    fn showing(gpu: &GpuInstance, accepted: Option<&AcceptedBuffers>) -> CompositorConfig {
        let programs_adapter = ProgramsAdapter::new(accepted.and_then(AcceptedBuffers::gpu));
        let hardware_buffers = crate::os::buffer_kind(gpu, accepted, &programs_adapter);
        tracing::info!(?hardware_buffers, "what programs' pictures are kept in");
        let accepted_formats = match accepted {
            Some(accepted) => crate::hardware_buffers::shown_formats(accepted, hardware_buffers),
            None => Vec::new(),
        };
        CompositorConfig {
            hardware_buffers,
            programs_adapter,
            accepted_formats: accepted_formats.into(),
            screenshots: Arc::new(Screenshots::new(Arc::clone(gpu), hardware_buffers)),
        }
    }

    /// The compositor as an app on `shell` reaches it, in these formats; none where `shell` has
    /// none.
    pub(crate) fn compositor(&self, shell: &Arc<Shell>) -> Option<Compositor> {
        let part = ShellPart::of(shell, |shell| shell.compositor.as_deref())?;
        Some(Compositor::new(part, Arc::clone(&self.accepted_formats)))
    }
}
