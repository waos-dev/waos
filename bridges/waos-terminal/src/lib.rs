//! WIT bridge for `waos:terminal/control@0.1.0`.

use std::sync::Arc;

use waos_cap_terminal::{CAP_TERMINAL, Terminal};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker};

/// Binds a `Terminal` control capability at `/svc/terminal.control`.
pub fn with_terminal(env: ProcessEnv, terminal: Arc<dyn Terminal>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_TERMINAL), terminal)
}

pub struct TerminalHost;

impl HasData for TerminalHost {
    type Data<'a> = TerminalView<'a>;
}

pub struct TerminalView<'a>(pub &'a mut ProcessHandle);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:terminal-host;
            world host {
                import waos:terminal/control@0.1.0;
            }
        ",
        path: ["wit/waos-terminal"],
        imports: {
            default: trappable,
        },
    });
}

use bindings::waos::terminal::control;

pub struct TerminalBridge;

impl Interface for TerminalBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        control::add_to_linker::<WasmProcess, TerminalHost>(linker, |wp| {
            TerminalView(wp.process_mut())
        })
    }
}

impl control::Host for TerminalView<'_> {
    fn get_size(&mut self) -> wasmtime::Result<Option<(u16, u16)>> {
        let term = self
            .0
            .namespace()
            .get::<dyn Terminal>(&Namespace::service_path(CAP_TERMINAL));
        Ok(term.map(|t| t.size()))
    }

    fn set_raw_mode(&mut self, enabled: bool) -> wasmtime::Result<Result<(), String>> {
        let Some(term) = self
            .0
            .namespace()
            .get::<dyn Terminal>(&Namespace::service_path(CAP_TERMINAL))
        else {
            return Ok(Err("terminal control capability not granted".to_owned()));
        };
        Ok(term.set_raw_mode(enabled))
    }
}

impl<T: Send + 'static> control::HostWithStore<T> for TerminalHost {
    async fn wait_interrupt(accessor: &Accessor<T, Self>) -> wasmtime::Result<bool> {
        let term = accessor.with(|mut access| {
            access
                .get()
                .0
                .namespace()
                .get::<dyn Terminal>(&Namespace::service_path(CAP_TERMINAL))
        });
        let Some(term) = term else {
            return Ok(false);
        };
        term.wait_interrupt().await;
        Ok(true)
    }
}
