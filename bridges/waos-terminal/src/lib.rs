//! WIT bridge for `waos:terminal/{tty,pty}@0.1.0`.

use std::sync::Arc;

use futures::stream;
use waos_bridge_waos_kernel::{HandleRep, ReaderObject, WriterObject};
use waos_cap_terminal::{CAP_TERMINAL, PtySession, Terminal};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess, stream_reader};
use wasmtime::component::{Access, Accessor, HasData, Linker, Resource, StreamReader};

/// Binds a controlling `Terminal` capability at `/svc/terminal`.
pub fn with_terminal(env: ProcessEnv, terminal: Arc<dyn Terminal>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_TERMINAL), terminal)
}

pub type SessionObject = Arc<PtySession>;

pub struct TerminalHost;

impl HasData for TerminalHost {
    type Data<'a> = TerminalView<'a>;
}

pub struct TerminalView<'a>(pub &'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:terminal-host;
            world host {
                import waos:terminal/tty@0.1.0;
                import waos:terminal/pty@0.1.0;
            }
        ",
        path: [
            "../waos-kernel/wit/waos-kernel",
            "wit/waos-terminal",
        ],
        imports: {
            "waos:terminal/tty.watch-size": store | trappable,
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

use bindings::waos::terminal::{pty, tty};

pub struct TerminalBridge;

impl Interface for TerminalBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fn view(wp: &mut WasmProcess) -> TerminalView<'_> {
            TerminalView(wp)
        }
        tty::add_to_linker::<_, TerminalHost>(linker, view)?;
        pty::add_to_linker::<_, TerminalHost>(linker, view)
    }
}

fn controlling_terminal(process: &ProcessHandle) -> Option<Arc<dyn Terminal>> {
    process
        .namespace()
        .get::<dyn Terminal>(&Namespace::service_path(CAP_TERMINAL))
}

impl tty::Host for TerminalView<'_> {
    fn get_size(&mut self) -> wasmtime::Result<Option<tty::Size>> {
        Ok(controlling_terminal(self.0.process()).map(|t| {
            let (cols, rows) = t.size();
            tty::Size { cols, rows }
        }))
    }

    fn set_raw_mode(&mut self, enabled: bool) -> wasmtime::Result<Result<(), String>> {
        let Some(term) = controlling_terminal(self.0.process()) else {
            return Ok(Err("terminal capability not granted".to_owned()));
        };
        Ok(term.set_raw_mode(enabled))
    }

    fn open_input(&mut self) -> wasmtime::Result<Option<Resource<ReaderObject>>> {
        let Some(reader) = controlling_terminal(self.0.process()).and_then(|t| t.open_input())
        else {
            return Ok(None);
        };
        let id = self.0.process().handles().add(reader)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn open_output(&mut self) -> wasmtime::Result<Option<Resource<WriterObject>>> {
        let Some(writer) = controlling_terminal(self.0.process()).and_then(|t| t.open_output())
        else {
            return Ok(None);
        };
        let id = self.0.process().handles().add(writer)?;
        Ok(Some(Resource::new_own(id.raw())))
    }
}

impl tty::HostWithStore<WasmProcess> for TerminalHost {
    fn watch_size(
        mut access: Access<'_, WasmProcess, Self>,
    ) -> wasmtime::Result<StreamReader<tty::Size>> {
        let updates = controlling_terminal(access.get().0.process()).map(|term| {
            let rx = term.watch_size();
            Box::pin(stream::unfold(rx, |mut rx| async move {
                rx.changed().await.ok()?;
                let (cols, rows) = *rx.borrow_and_update();
                Some((tty::Size { cols, rows }, rx))
            }))
        });
        stream_reader(access, updates, |_, size| Ok(size))
    }

    async fn wait_interrupt(accessor: &Accessor<WasmProcess, Self>) -> wasmtime::Result<bool> {
        let term = accessor.with(|mut access| controlling_terminal(access.get().0.process()));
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
            .process()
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
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(writer) = session.take_master_input() else {
            return Ok(None);
        };
        let id = self.0.process().handles().add(writer)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn take_master_output(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<ReaderObject>>> {
        let session = self
            .0
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(reader) = session.take_master_output() else {
            return Ok(None);
        };
        let id = self.0.process().handles().add(reader)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn take_slave_stdin(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<HandleRep>>> {
        let session = self
            .0
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(handle) = session.take_slave_stdin_handle() else {
            return Ok(None);
        };
        let id = self.0.process().handles().add(handle)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn take_slave_stdout(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Option<Resource<HandleRep>>> {
        let session = self
            .0
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let Some(handle) = session.take_slave_stdout_handle() else {
            return Ok(None);
        };
        let id = self.0.process().handles().add(handle)?;
        Ok(Some(Resource::new_own(id.raw())))
    }

    fn slave_terminal(
        &mut self,
        self_: Resource<SessionObject>,
    ) -> wasmtime::Result<Resource<HandleRep>> {
        let session = self
            .0
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        let id = self.0.process().handles().add(session.slave_terminal())?;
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
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        session.set_size(cols, rows);
        Ok(())
    }

    fn is_raw_mode(&mut self, self_: Resource<SessionObject>) -> wasmtime::Result<bool> {
        let session = self
            .0
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        Ok(session.is_raw_mode())
    }

    fn interrupt(&mut self, self_: Resource<SessionObject>) -> wasmtime::Result<()> {
        let session = self
            .0
            .process()
            .handles()
            .get::<PtySession>(HandleId::from_raw(self_.rep()))?;
        session.interrupt();
        Ok(())
    }

    fn drop(&mut self, rep: Resource<SessionObject>) -> wasmtime::Result<()> {
        self.0
            .process()
            .handles()
            .close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}
