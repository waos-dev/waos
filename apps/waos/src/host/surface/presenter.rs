//! Dedicated presenter thread that waits for each frame's GPU work to finish before handing its
//! hardware buffer to the view's [`CompositionLayer`].
//!
//! Invariant: a frame reaches the compositor only after its GPU submission completes, and holds
//! its [`FrameInFlight`] guard until presentation succeeds or is skipped (pacing ticks via
//! `MAX_FRAMES_IN_FLIGHT`). Dropping [`FramePresenter`] closes the channel; the thread drains
//! queued frames and exits.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Duration;

use waft_embedder::{CompositionLayer, HardwareBuffer};
use waos_cap_gpu::GpuObject;
use wgpu_core::SubmissionIndex;
use wgpu_core::device::WaitIdleError;
use wgpu_core::id::DeviceId;
use wgpu_types::PollType;

use super::FrameCounts;
use super::pool::BufferLease;
use crate::host::registry::{FrameInFlight, MAX_FRAMES_IN_FLIGHT};
use crate::os::{self, Readback};

/// Upper bound on waiting for a frame's GPU submission before skipping the frame so a hung or lost
/// GPU cannot stall the view forever.
const GPU_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Handle to a surface's background presenter thread.
pub(super) struct FramePresenter {
    sender: SyncSender<PendingFrame>,
}

/// A presented frame waiting for its GPU submission to complete before compositor handover.
pub(super) struct PendingFrame {
    /// Keeps the device alive while waiting for `submission`.
    pub(super) device: Arc<GpuObject<DeviceId>>,
    /// Submission that produced this frame; `None` waits for all submitted work on `device`.
    pub(super) submission: Option<SubmissionIndex>,
    /// The frame's pixels to write into its shared memory once `submission` is done.
    pub(super) readback: Option<Readback>,
    pub(super) buffer: Arc<dyn HardwareBuffer>,
    /// Buffer lease transferred to the compositor layer's `released` callback.
    pub(super) lease: Arc<BufferLease>,
    pub(super) frame_in_flight: FrameInFlight,
}

impl FramePresenter {
    /// Spawns the presenter thread for `layer`, recording presented frame counts in `counts`.
    pub(super) fn start(layer: Arc<dyn CompositionLayer>, counts: Arc<FrameCounts>) -> Self {
        let (sender, receiver) = mpsc::sync_channel(MAX_FRAMES_IN_FLIGHT);
        let started = thread::Builder::new()
            .name("waos-frame-presenter".to_owned())
            .spawn(move || os::autoreleasepool(|| present_loop(layer, &counts, &receiver)));
        if let Err(err) = started {
            tracing::warn!("failed to spawn frame presenter thread: {err}");
        }
        Self { sender }
    }

    /// Queues `frame` for FIFO presentation once its GPU work completes, blocking only if a
    /// non-vsync-paced guest already has [`MAX_FRAMES_IN_FLIGHT`] frames queued.
    pub(super) fn present(&self, frame: PendingFrame) {
        // Fails only if the presenter thread could not start; dropping `frame` releases its lease
        // and in-flight slot immediately.
        let _ = self.sender.send(frame);
    }
}

/// Owns `layer` so it drops inside the thread's autorelease pool.
fn present_loop(
    layer: Arc<dyn CompositionLayer>,
    counts: &FrameCounts,
    frames: &Receiver<PendingFrame>,
) {
    for frame in frames {
        os::autoreleasepool(|| present_frame(&*layer, counts, frame));
    }
}

/// Presents `frame` once its GPU work completes, or skips it on GPU error/timeout; drops
/// `frame_in_flight` last to release the pacing slot.
fn present_frame(layer: &dyn CompositionLayer, counts: &FrameCounts, frame: PendingFrame) {
    let PendingFrame {
        device,
        submission,
        readback,
        buffer,
        lease,
        frame_in_flight,
    } = frame;
    let ready = wait_for_gpu(&device, submission)
        .map_err(|err| format!("GPU wait failed: {err}"))
        .and_then(|()| readback.map_or(Ok(()), Readback::finish));
    match ready {
        Ok(()) => {
            layer.present(buffer, Vec::new(), Box::new(move || drop(lease)));
            counts.presented_frames.fetch_add(1, Ordering::Relaxed);
        }
        Err(err) => {
            drop(lease);
            tracing::warn!("skipped frame: {err}");
        }
    }
    drop(frame_in_flight);
}

fn wait_for_gpu(
    device: &GpuObject<DeviceId>,
    submission: Option<SubmissionIndex>,
) -> Result<(), WaitIdleError> {
    let wait = PollType::Wait {
        submission_index: submission,
        timeout: Some(GPU_WAIT_TIMEOUT),
    };
    device
        .instance()
        .device_poll(device.id(), wait)
        .map(|_status| ())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::mpsc::Sender;

    use waft_embedder::{HardwareBufferFormat, HardwareBufferUsage, LayerPicture, Placement};
    use waft_test::MockHardwareBuffer;
    use waos_cap_clocks::HostClock;
    use waos_cap_gpu::Gpu;
    use waos_cap_views::view_event_channel;
    use wgpu_core::id::QueueId;

    use super::*;
    use crate::host::registry::FrameScheduler;

    /// Test layer that retains every `released` callback until drop, then reports total presents.
    struct RetainingLayer {
        callbacks: Mutex<Vec<Box<dyn FnOnce() + Send + Sync>>>,
        on_drop: Sender<usize>,
    }

    impl CompositionLayer for RetainingLayer {
        fn present(
            &self,
            _buffer: Arc<dyn HardwareBuffer>,
            _children: Vec<(Arc<dyn CompositionLayer>, Placement)>,
            released: Box<dyn FnOnce() + Send + Sync>,
        ) {
            self.callbacks.lock().unwrap().push(released);
        }

        fn current_picture(&self) -> Option<LayerPicture> {
            None
        }
    }

    impl Drop for RetainingLayer {
        fn drop(&mut self) {
            let callbacks = std::mem::take(&mut *self.callbacks.lock().unwrap());
            let presents = callbacks.len();
            drop(callbacks);
            let _ = self.on_drop.send(presents);
        }
    }

    fn start_presenter() -> (FramePresenter, Arc<FrameCounts>, Receiver<usize>) {
        let (on_drop, layer_dropped) = mpsc::channel();
        let layer = Arc::new(RetainingLayer {
            callbacks: Mutex::default(),
            on_drop,
        });
        let counts = Arc::new(FrameCounts::default());
        (
            FramePresenter::start(layer, Arc::clone(&counts)),
            counts,
            layer_dropped,
        )
    }

    fn noop_device() -> (Arc<GpuObject<DeviceId>>, GpuObject<QueueId>) {
        let gpu = Gpu::simulated();
        let instance = gpu.instance();
        let adapter = instance
            .request_adapter(
                &wgpu_types::RequestAdapterOptions::default(),
                wgpu_types::Backends::NOOP,
                None,
            )
            .unwrap();
        let (device, queue) = instance
            .adapter_request_device(
                adapter,
                &wgpu_types::DeviceDescriptor::default(),
                None,
                None,
            )
            .unwrap();
        (
            Arc::new(GpuObject::new(device, instance)),
            GpuObject::new(queue, instance),
        )
    }

    fn saturated_scheduler() -> (FrameScheduler, Vec<FrameInFlight>, Receiver<()>) {
        let (armed_tx, armed) = mpsc::channel();
        let (events_tx, _events_rx) = view_event_channel();
        let scheduler = FrameScheduler::new(
            events_tx,
            Arc::new(HostClock::new()),
            None,
            Some(Arc::new(move |_| {
                let _ = armed_tx.send(());
            })),
            true,
            None,
        );
        let in_flight = (0..MAX_FRAMES_IN_FLIGHT)
            .map(|_| scheduler.begin_frame())
            .collect();
        scheduler.request_frame();
        (scheduler, in_flight, armed)
    }

    fn pending_frame(
        device: &Arc<GpuObject<DeviceId>>,
        lease: Arc<BufferLease>,
        frame_in_flight: FrameInFlight,
    ) -> PendingFrame {
        PendingFrame {
            device: Arc::clone(device),
            submission: None,
            readback: None,
            buffer: Arc::new(MockHardwareBuffer {
                width: 64,
                height: 64,
                format: HardwareBufferFormat::Bgra8,
                usage: HardwareBufferUsage::ALL,
            }),
            lease,
            frame_in_flight,
        }
    }

    #[test]
    fn presents_frame_and_releases_in_flight_slot() {
        let (device, _queue) = noop_device();
        let (_scheduler, mut in_flight, armed) = saturated_scheduler();
        let (presenter, counts, layer_dropped) = start_presenter();

        presenter.present(pending_frame(
            &device,
            Arc::new(BufferLease),
            in_flight.pop().unwrap(),
        ));
        drop(presenter);

        assert_eq!(layer_dropped.recv(), Ok(1));
        assert_eq!(counts.presented_frames.load(Ordering::Relaxed), 1);
        assert!(armed.try_recv().is_ok());
    }

    #[test]
    fn drains_pending_frames_and_releases_leases_on_drop() {
        let (device, _queue) = noop_device();
        let (_scheduler, in_flight, _armed) = saturated_scheduler();
        let (presenter, _counts, layer_dropped) = start_presenter();
        let weak_leases: Vec<_> = in_flight
            .into_iter()
            .map(|frame_in_flight| {
                let lease = Arc::new(BufferLease);
                let weak = Arc::downgrade(&lease);
                presenter.present(pending_frame(&device, lease, frame_in_flight));
                weak
            })
            .collect();

        drop(presenter);

        assert_eq!(layer_dropped.recv(), Ok(MAX_FRAMES_IN_FLIGHT));
        assert!(weak_leases.iter().all(|weak| weak.strong_count() == 0));
    }
}
