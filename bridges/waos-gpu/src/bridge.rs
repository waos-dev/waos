//! WaOS `Interface` adapter connecting `wasdk:gpu@1.0.0` and `waos:gpu/surface-handles@0.1.0`
//! to `Store<WasmProcess>` and `/svc/gpu`, with zero dependency on `waos-cap-views`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use waos_bridge_waos_kernel::HandleRep;
use waos_cap_gpu::{CAP_GPU, Gpu, GpuHandle, SurfaceTarget};
use waos_kernel::{HandleId, Namespace, ProcessEnv};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};
use wgpu_core::global::Global;
use wgpu_core::id::{AdapterId, SurfaceId};

use crate::{
    AdapterChooser, Device, DeviceListener, DeviceOpener, GpuCtx, HasGpuCtx, SubmissionGate,
    Surface, wasdk,
};

struct HandleDeviceTracker(Arc<GpuHandle>);

impl DeviceListener for HandleDeviceTracker {
    fn opened(&self, device: &Device) {
        let _ = self.0.track_device(device.raw_device());
    }
}

struct HandleSubmissionGate(Arc<GpuHandle>);

impl SubmissionGate for HandleSubmissionGate {
    fn until_allowed(&self) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        self.0.until_allowed()
    }

    fn while_allowed(&self, submit: &mut dyn FnMut()) -> bool {
        self.0.while_allowed(submit)
    }
}

/// Per-store private session holding this Wasm instance's `wasdk:gpu` protocol objects and
/// the most recently resolved `wgpu_core::Global` instance handle.
#[derive(Default)]
struct GpuSession {
    table: ResourceTable,
    instance: Option<Arc<Global>>,
    adapter_chooser: Option<Arc<dyn AdapterChooser>>,
    device_opener: Option<Arc<dyn DeviceOpener>>,
    device_tracker: Option<HandleDeviceTracker>,
    submission_gate: Option<HandleSubmissionGate>,
}

/// Binds a `GpuHandle` capability at `/svc/gpu`.
pub fn with_gpu(env: ProcessEnv, gpu: Arc<GpuHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_GPU), gpu)
}

struct DenyAdapterChooser;

impl AdapterChooser for DenyAdapterChooser {
    fn choose(
        &self,
        _instance: &Global,
        _options: &wgpu_types::RequestAdapterOptions<SurfaceId>,
    ) -> Option<AdapterId> {
        None
    }
}

fn deny_adapters() -> &'static dyn AdapterChooser {
    static DENY: DenyAdapterChooser = DenyAdapterChooser;
    &DENY
}

fn fallback_noop_instance() -> &'static Arc<Global> {
    static INSTANCE: OnceLock<Arc<Global>> = OnceLock::new();
    INSTANCE.get_or_init(|| Gpu::simulated().instance().clone())
}

fn gpu_ctx_for(wp: &mut WasmProcess) -> GpuCtx<'_> {
    let (proc, session) = wp.split_mut::<GpuSession>();
    let gpu_handle = proc
        .namespace()
        .get::<GpuHandle>(&Namespace::service_path(CAP_GPU));

    let resolved = gpu_handle.and_then(|h| {
        let inst = h.instance().ok()?.clone();
        let chooser = h.adapter_chooser().ok()?.cloned();
        let opener = h.device_opener().ok()?.cloned();
        Some((h, inst, chooser, opener))
    });

    match resolved {
        Some((handle, inst, chooser, opener)) => {
            let instance = session.instance.insert(inst);
            session.adapter_chooser = chooser;
            session.device_opener = opener;
            let tracker = session
                .device_tracker
                .insert(HandleDeviceTracker(handle.clone()));
            let gate = session.submission_gate.insert(HandleSubmissionGate(handle));
            GpuCtx {
                instance,
                table: &mut session.table,
                adapters: session.adapter_chooser.as_deref(),
                device_opener: session.device_opener.as_deref(),
                submissions: Some(gate),
                devices: Some(tracker),
            }
        }
        None => GpuCtx {
            instance: fallback_noop_instance(),
            table: &mut session.table,
            adapters: Some(deny_adapters()),
            device_opener: None,
            submissions: None,
            devices: None,
        },
    }
}

mod surface_handles_bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:gpu-surface-host;
            world host {
                import waos:gpu/surface-handles@0.1.0;
            }
        ",
        path: [
            "../waos-kernel/wit/waos-kernel",
            "wit/wasdk-gpu",
            "wit/waos-gpu-surface",
        ],
        imports: {
            default: trappable,
        },
        with: {
            "waos:kernel/handles.handle": waos_bridge_waos_kernel::HandleRep,
            "wasdk:gpu/gpu.surface": crate::Surface,
        },
    });
}

use surface_handles_bindings::waos::gpu::surface_handles;

struct SurfaceHandlesHost;

impl HasData for SurfaceHandlesHost {
    type Data<'a> = SurfaceHandlesView<'a>;
}

struct SurfaceHandlesView<'a>(&'a mut WasmProcess);

impl surface_handles::Host for SurfaceHandlesView<'_> {
    fn from_handle(
        &mut self,
        target: Resource<HandleRep>,
    ) -> wasmtime::Result<Result<Resource<Surface>, String>> {
        let (proc, session) = self.0.split_mut::<GpuSession>();
        let id = HandleId::from_raw(target.rep());
        let obj = proc.handles().get::<dyn SurfaceTarget>(id);
        let _ = proc.handles().close(id);

        let target = match obj {
            Ok(t) => t,
            Err(e) => return Ok(Err(format!("handle is not a GPU surface target: {e}"))),
        };

        Ok(Ok(session.table.push(Surface::new(target))?))
    }
}

/// Built-in WaOS WIT bridge for `wasdk:gpu@1.0.0` and `waos:gpu/surface-handles@0.1.0`.
pub struct GpuBridge;

impl Interface for GpuBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        wasdk::gpu::types::add_to_linker::<_, HasGpuCtx>(linker, gpu_ctx_for)?;
        wasdk::gpu::gpu::add_to_linker::<_, HasGpuCtx>(linker, gpu_ctx_for)?;
        surface_handles::add_to_linker::<_, SurfaceHandlesHost>(linker, |wp| SurfaceHandlesView(wp))
    }
}
