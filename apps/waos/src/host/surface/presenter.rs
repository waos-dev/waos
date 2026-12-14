//! Compositor frame handover for [`super::CompositionSurfaceTarget`].
//!
//! On Apple (`os::present_requires_gpu_completion() == false`), `waitUntilScheduled` has already
//! run so buffers are handed straight to [`CompositionLayer::present`] with zero background
//! threads. Platforms without explicit compositor fences use a lazy bounded worker thread.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use waft_embedder::CompositionLayer;
use waos_cap_gpu::Gpu;
use wgpu_core::id::DeviceId;
use wgpu_types::{PollStatus, PollType};

use super::pool::SwapchainSlot;
use crate::os;

const PRESENT_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

struct PresentJob {
    slot: Arc<SwapchainSlot>,
    device_id: DeviceId,
    submission_index: Option<wgpu_core::SubmissionIndex>,
}

/// Hands submitted swapchain slots to [`CompositionLayer`].
pub(super) struct FramePresenter {
    gpu: Arc<Gpu>,
    layer: Arc<dyn CompositionLayer>,
    worker: Mutex<Option<mpsc::SyncSender<PresentJob>>>,
}

impl FramePresenter {
    pub(super) fn new(gpu: Arc<Gpu>, layer: Arc<dyn CompositionLayer>) -> Self {
        Self {
            gpu,
            layer,
            worker: Mutex::new(None),
        }
    }

    pub(super) fn present(
        &self,
        slot: Arc<SwapchainSlot>,
        device_id: DeviceId,
        submission_index: Option<wgpu_core::SubmissionIndex>,
        max_frame_latency: usize,
    ) {
        if !os::present_requires_gpu_completion() {
            present_slot(&*self.layer, slot);
            return;
        }
        let tx = self.worker_sender(max_frame_latency + 1);
        let job = PresentJob {
            slot,
            device_id,
            submission_index,
        };
        if let Err(err) = tx.send(job) {
            tracing::warn!("surface presenter worker exited; releasing compositor hold");
            err.0.slot.release_compositor();
        }
    }

    fn worker_sender(&self, bound: usize) -> mpsc::SyncSender<PresentJob> {
        let mut guard = self.worker.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .get_or_insert_with(|| {
                spawn_presenter_worker(Arc::clone(&self.gpu), Arc::clone(&self.layer), bound)
            })
            .clone()
    }
}

fn present_slot(layer: &dyn CompositionLayer, slot: Arc<SwapchainSlot>) {
    let buffer = Arc::clone(slot.buffer());
    layer.present(
        buffer,
        Vec::new(),
        Box::new(move || slot.release_compositor()),
    );
}

fn spawn_presenter_worker(
    gpu: Arc<Gpu>,
    layer: Arc<dyn CompositionLayer>,
    bound: usize,
) -> mpsc::SyncSender<PresentJob> {
    let (tx, rx) = mpsc::sync_channel::<PresentJob>(bound.max(2));
    let spawned = thread::Builder::new()
        .name("waos-surface-present".to_owned())
        .spawn(move || {
            for job in rx {
                let poll = gpu.instance().device_poll(
                    job.device_id,
                    PollType::Wait {
                        submission_index: job.submission_index,
                        timeout: Some(PRESENT_WAIT_TIMEOUT),
                    },
                );
                if gpu.is_suspended() {
                    job.slot.release_compositor();
                    continue;
                }
                match poll {
                    Ok(PollStatus::QueueEmpty | PollStatus::WaitSucceeded) => {
                        present_slot(&*layer, job.slot);
                    }
                    Ok(PollStatus::Poll) => {
                        tracing::warn!("skipping frame present after GPU wait timed out");
                        job.slot.release_compositor();
                    }
                    Err(err) => {
                        tracing::warn!("skipping frame present after GPU wait failed: {err}");
                        job.slot.release_compositor();
                    }
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("failed to spawn surface presenter thread: {err}");
    }
    tx
}
