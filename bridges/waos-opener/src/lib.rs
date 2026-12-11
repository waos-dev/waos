//! WIT bridge for `wasdk:opener/opener@0.1.0`, gated by `/svc/opener`.
//!
//! File operations (`open-file`, `reveal-file`) resolve guest paths strictly through the calling
//! process's `Namespace` (`waos_cap_files::resolve_host_path`), enforcing directory read rights,
//! live revocation, and mount confinement before handing the backing host path to `OpenerHandle`.

use std::path::PathBuf;
use std::sync::Arc;

use waos_cap_files::{FileError, resolve_host_path};
use waos_cap_opener::{CAP_OPENER, OpenerError, OpenerHandle};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker};

/// Binds an `OpenerHandle` capability at `/svc/opener`.
pub fn with_opener(env: ProcessEnv, opener: Arc<OpenerHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_OPENER), opener)
}

struct OpenerHost;

impl HasData for OpenerHost {
    type Data<'a> = OpenerView<'a>;
}

struct OpenerView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:opener-host;
            world host {
                import wasdk:opener/opener@0.1.0;
            }
        ",
        path: "wit/wasdk-opener",
        imports: {
            default: trappable,
        },
    });
}

use bindings::wasdk::opener::opener as wit;

pub struct OpenerBridge;

impl Interface for OpenerBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        wit::add_to_linker::<_, OpenerHost>(linker, |wp| OpenerView(wp))
    }
}

fn get_opener(proc: &ProcessHandle) -> Option<Arc<OpenerHandle>> {
    proc.namespace()
        .get::<OpenerHandle>(&Namespace::service_path(CAP_OPENER))
}

fn resolve_for_opener(proc: &ProcessHandle, guest_path: &str) -> Result<PathBuf, wit::OpenerError> {
    match resolve_host_path(proc.namespace(), guest_path) {
        Ok(Some(host_path)) => Ok(host_path),
        Ok(None) => Err(wit::OpenerError::Unsupported),
        Err(FileError::AccessDenied | FileError::Revoked) => Err(wit::OpenerError::Denied),
        Err(FileError::NotFound) => Err(wit::OpenerError::Failed("path not found".to_owned())),
        Err(FileError::Invalid) => Err(wit::OpenerError::Failed("invalid guest path".to_owned())),
        Err(err) => Err(wit::OpenerError::Failed(err.to_string())),
    }
}

fn to_wit_error(err: OpenerError) -> wit::OpenerError {
    match err {
        OpenerError::Denied => wit::OpenerError::Denied,
        OpenerError::NoApp => wit::OpenerError::NoApp,
        OpenerError::Unsupported => wit::OpenerError::Unsupported,
        OpenerError::Failed(msg) => wit::OpenerError::Failed(msg),
    }
}

impl wit::Host for OpenerView<'_> {}

impl wit::HostWithStore<WasmProcess> for OpenerHost {
    async fn can_open_link(
        accessor: &Accessor<WasmProcess, Self>,
        url: String,
    ) -> wasmtime::Result<Option<bool>> {
        let opener = accessor.with(|mut access| get_opener(access.get().0.process()));
        let Some(opener) = opener else {
            return Ok(Some(false));
        };
        Ok(opener.can_open_link(&url).await)
    }
    async fn open_link(
        accessor: &Accessor<WasmProcess, Self>,
        url: String,
    ) -> wasmtime::Result<Result<(), wit::OpenerError>> {
        let opener = accessor.with(|mut access| get_opener(access.get().0.process()));
        let Some(opener) = opener else {
            return Ok(Err(wit::OpenerError::Denied));
        };
        Ok(opener.open_link(&url).await.map_err(to_wit_error))
    }

    async fn open_file(
        accessor: &Accessor<WasmProcess, Self>,
        path: String,
    ) -> wasmtime::Result<Result<(), wit::OpenerError>> {
        let resolved = accessor.with(|mut access| {
            let proc = access.get().0.process();
            let opener = get_opener(proc).ok_or(wit::OpenerError::Denied)?;
            let host_path = resolve_for_opener(proc, &path)?;
            Ok::<_, wit::OpenerError>((opener, host_path))
        });
        let (opener, host_path) = match resolved {
            Ok(pair) => pair,
            Err(err) => return Ok(Err(err)),
        };
        Ok(opener.open_file(&host_path).await.map_err(to_wit_error))
    }

    async fn reveal_file(
        accessor: &Accessor<WasmProcess, Self>,
        path: String,
    ) -> wasmtime::Result<Result<(), wit::OpenerError>> {
        let resolved = accessor.with(|mut access| {
            let proc = access.get().0.process();
            let opener = get_opener(proc).ok_or(wit::OpenerError::Denied)?;
            let host_path = resolve_for_opener(proc, &path)?;
            Ok::<_, wit::OpenerError>((opener, host_path))
        });
        let (opener, host_path) = match resolved {
            Ok(pair) => pair,
            Err(err) => return Ok(Err(err)),
        };
        Ok(opener.reveal_file(&host_path).await.map_err(to_wit_error))
    }
}
