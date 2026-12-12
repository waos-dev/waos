//! WIT bridge for `wasdk:lifecycle/lifecycle@0.1.0`, gated by `/svc/lifecycle`.

use std::sync::Arc;

use waos_cap_lifecycle::{CAP_LIFECYCLE, LifecycleHandle, LifecycleState};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess, stream_reader};
use wasmtime::component::{Access, HasData, Linker, StreamReader};

/// Binds a [`LifecycleHandle`] capability at `/svc/lifecycle`.
pub fn with_lifecycle(env: ProcessEnv, lifecycle: Arc<LifecycleHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_LIFECYCLE), lifecycle)
}

struct LifecycleHost;

impl HasData for LifecycleHost {
    type Data<'a> = LifecycleView<'a>;
}

struct LifecycleView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:lifecycle-host;
            world host {
                import wasdk:lifecycle/lifecycle@0.1.0;
            }
        ",
        path: ["wit/wasdk-lifecycle"],
        imports: {
            "wasdk:lifecycle/lifecycle.watch-lifecycle": store | trappable,
            default: trappable,
        },
    });
}

use bindings::wasdk::lifecycle::lifecycle;

pub struct LifecycleBridge;

impl Interface for LifecycleBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        lifecycle::add_to_linker::<_, LifecycleHost>(linker, |wp| LifecycleView(wp))
    }
}

fn get_lifecycle(proc: &ProcessHandle) -> Option<Arc<LifecycleHandle>> {
    proc.namespace()
        .get::<LifecycleHandle>(&Namespace::service_path(CAP_LIFECYCLE))
}

impl lifecycle::Host for LifecycleView<'_> {
    fn state(&mut self) -> wasmtime::Result<lifecycle::LifecycleState> {
        let state = get_lifecycle(self.0.process())
            .and_then(|h| h.state().ok())
            .unwrap_or(LifecycleState::Resumed);
        Ok(to_wit_state(state))
    }
}

impl lifecycle::HostWithStore<WasmProcess> for LifecycleHost {
    fn watch_lifecycle(
        mut access: Access<WasmProcess, Self>,
    ) -> wasmtime::Result<StreamReader<()>> {
        let stream =
            get_lifecycle(access.get().0.process()).and_then(|h| h.subscribe_changes().ok());
        stream_reader(access, stream, |_, ()| Ok(()))
    }
}

fn to_wit_state(state: LifecycleState) -> lifecycle::LifecycleState {
    match state {
        LifecycleState::Resumed => lifecycle::LifecycleState::Resumed,
        LifecycleState::Inactive => lifecycle::LifecycleState::Inactive,
        LifecycleState::Hidden => lifecycle::LifecycleState::Hidden,
        LifecycleState::Paused => lifecycle::LifecycleState::Paused,
    }
}
