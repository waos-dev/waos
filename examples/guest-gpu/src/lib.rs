//! WASI 0.3 guest exercising `wasdk:gpu@1.0.0` (adapter capability check, device/queue creation,
//! mapped buffer write/readback, command encoder submit, and `on-submitted-work-done`).

wit_bindgen::generate!({
    inline: "
        package waos:guest-gpu;
        world guest {
            import wasi:cli/stdout@0.3.0;
            import wasdk:gpu/types@1.0.0;
            import wasdk:gpu/gpu@1.0.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-gpu/wit/deps/wasdk-gpu-1.0.0",
    ],
    generate_all,
});

use exports::wasi::cli::run::Guest;
use wasdk::gpu::gpu::{self, DeviceDescriptor, RequestAdapterOptions};
use wasdk::gpu::types::{BufferDescriptor, BufferUsages, Limits, MemoryHints, PowerPreference};
use wasi::cli::stdout;

struct GuestGpu;

impl Guest for GuestGpu {
    async fn run() -> Result<(), ()> {
        let adapter = gpu::request_adapter(RequestAdapterOptions {
            power_preference: PowerPreference::None,
            force_fallback_adapter: false,
            compatible_surface: None,
        })
        .await;

        let Some(adapter) = adapter else {
            write_stdout("NO_GPU\n").await;
            return Ok(());
        };

        let required_limits = Limits::new();
        let (device, queue) = adapter
            .request_device(DeviceDescriptor {
                label: Some("guest-gpu-device".to_owned()),
                required_features: Vec::new(),
                required_limits: &required_limits,
                memory_hints: MemoryHints::Performance,
            })
            .await
            .map_err(|_| ())?;

        let payload = b"hello waos4 gpu!";
        let buf = device.create_buffer(&BufferDescriptor {
            label: Some("staging".to_owned()),
            size: payload.len() as u64,
            usage: BufferUsages::MAP_WRITE | BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        buf.write_mapped_range(0, payload);
        let readback = buf.read_mapped_range(0, payload.len() as u64);
        buf.unmap();

        let encoder = device.create_command_encoder(Some("empty-encoder"));
        let cmd = gpu::CommandEncoder::finish(encoder);
        let _ = queue.submit(vec![cmd]);
        queue.on_submitted_work_done().await;

        let text = String::from_utf8_lossy(&readback);
        write_stdout(&format!("GPU_OK:{text}\n")).await;
        Ok(())
    }
}

async fn write_stdout(text: &str) {
    let (mut tx, rx) = wit_stream::new();
    let done = stdout::write_via_stream(rx);
    let _ = tx.write_all(text.as_bytes().to_vec()).await;
    drop(tx);
    let _ = done.await;
}

export!(GuestGpu);
