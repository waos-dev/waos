//! WIT bridge for `waos:terminal/{control,pty}@0.1.0`.

use std::sync::Arc;

use waos_bridge_waos_kernel::{HandleRep, ReaderObject, WriterObject};
use waos_cap_terminal::{CAP_TERMINAL, PtySession, Terminal};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker, Resource};

/// Binds a `Terminal` control capability at `/svc/terminal.control`.
pub fn with_terminal(env: ProcessEnv, terminal: Arc<dyn Terminal>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_TERMINAL), terminal)
}

pub type SessionObject = Arc<PtySession>;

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
                import waos:terminal/pty@0.1.0;
            }
        ",
        path: [
            "../waos-kernel/wit/waos-kernel",
            "wit/waos-terminal",
        ],
        imports: {
            default: trappable,
        },
        with: {
            "waos:kernel/handles.handle": waos_bridge_waos_kernel::HandleRep,
            "waos:kernel/pipe.reader": waos_bridge_waos_kernel::ReaderObject,
            "waos:kernel/pipe.writer": waos_bridge_waos_kernel::WriterObject,
            "waos:terminal/pty.session": super::SessionObject,
        },
    });
}

use bindings::waos::terminal::{control, pty};

pub struct TerminalBridge;

impl Interface for TerminalBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fn view(wp: &mut WasmProcess) -> TerminalView<'_> {
            TerminalView(wp.process_mut())
        }
        control::add_to_linker::<_, TerminalHost>(linker, view)?;
        pty::add_to_linker::<_, TerminalHost>(linker, view)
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

impl pty::Host for TerminalView<'_> {}

impl pty::HostSession for TerminalView<'_> {
    fn new(&mut self, cols: u16, rows: u16) -> wasmtime::Result<Resource<SessionObject>> {
        let id = self
            .0
            .handles()
            .add(Arc::new(PtySession::new(cols, rows)))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn take_master_input(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<WriterObject>>> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(writer) = session.take_master_input() else {
            return Ok(None);
        };
        let id = self.0.handles().add(writer)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn take_master_output(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<ReaderObject>>> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(reader) = session.take_master_output() else {
            return Ok(None);
        };
        let id = self.0.handles().add(reader)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn take_slave_stdin(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<HandleRep>>> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(reader) = session.take_slave_stdin() else {
            return Ok(None);
        };
        let id = self.0.handles().add(reader)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn take_slave_stdout(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<HandleRep>>> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(writer) = session.take_slave_stdout() else {
            return Ok(None);
        };
        let id = self.0.handles().add(writer)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn slave_control(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Resource<HandleRep>> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let id = self.0.handles().add(session.slave_control())?;
        Ok(Resource::new_own(id.raw()))
    }

    fn set_size(
        &mut self,
        self_: Resource<SessionObject>,
        cols: u16,
        rows: u16,
    ) -> wasmtime::Result<()> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        session.set_size(cols, rows);
        Ok(())
    }

    fn is_raw_mode(&mut self, self_: Resource<SessionObject>) -> wasmtime::Result<bool> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        Ok(session.is_raw_mode())
    }

    fn interrupt(&mut self, self_: Resource<SessionObject>) -> wasmtime::Result<()> {
        let session = self
            .0
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        session.interrupt();
        Ok(())
    }

    fn drop(&mut self, rep: Resource<SessionObject>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}
