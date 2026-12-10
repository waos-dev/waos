//! Deterministic headless E2E tests for `wasdk:gpu@1.0.0` backed by `Gpu::simulated()` (`noop`):
//! - Process without `/svc/gpu` gets `None` from `request-adapter`.
//! - Process with `GpuHandle` opens device & queue, writes/reads mapped buffer, submits work.
//! - Revoking `GpuHandle` immediately prevents adapter acquisition.

use std::io;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_gpu::{Gpu, GpuHandle};
use waos_kernel::{ByteWriter, ExitStatus, RevokeGate};

struct BufferSink(Mutex<Vec<u8>>);

impl BufferSink {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Vec::new())))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[async_trait]
impl ByteWriter for BufferSink {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.0.lock().unwrap().extend_from_slice(&bytes);
        Ok(())
    }
}

#[tokio::test]
async fn guest_without_gpu_capability_gets_no_adapter() {
    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();
    let stdout = BufferSink::new();
    let spec = LaunchSpec::new("guest-gpu")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()));

    let proc = system
        .launch(waos_test_programs::GPU_GUEST, spec)
        .await
        .unwrap();
    assert_eq!(proc.wait().await, ExitStatus::Exited(0));
    assert_eq!(stdout.text(), "NO_GPU\n");
}

#[tokio::test]
async fn guest_with_simulated_gpu_runs_device_buffer_and_queue_submit() {
    let gpu = Arc::new(Gpu::simulated());
    let gate = RevokeGate::new();
    let handle = Arc::new(GpuHandle::new(gpu, gate.token()));

    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();
    let stdout = BufferSink::new();
    let spec = LaunchSpec::new("guest-gpu")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()))
        .with_gpu(handle);

    let proc = system
        .launch(waos_test_programs::GPU_GUEST, spec)
        .await
        .unwrap();
    assert_eq!(proc.wait().await, ExitStatus::Exited(0));
    assert_eq!(stdout.text(), "GPU_OK:hello waos4 gpu!\n");
}

#[tokio::test]
async fn revoked_gpu_handle_denies_adapter_acquisition() {
    let gpu = Arc::new(Gpu::simulated());
    let gate = RevokeGate::new();
    let handle = Arc::new(GpuHandle::new(gpu, gate.token()));
    gate.revoke();

    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();
    let stdout = BufferSink::new();
    let spec = LaunchSpec::new("guest-gpu")
        .with_stdio(Stdio::with_sinks(stdout.clone(), BufferSink::new()))
        .with_gpu(handle);

    let proc = system
        .launch(waos_test_programs::GPU_GUEST, spec)
        .await
        .unwrap();
    assert_eq!(proc.wait().await, ExitStatus::Exited(0));
    assert_eq!(stdout.text(), "NO_GPU\n");
}
