//! WIT bridge for `waos:permissions/broker@0.1.0`.

use std::sync::{Arc, Mutex};

use waos_cap_permissions::{CAP_PERMISSIONS_BROKER, PermissionBroker, PermissionRequest};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, ProcessResources, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker, Resource};

/// Binds a `PermissionBroker` capability at `/svc/permissions.broker`.
pub fn with_permission_broker(env: ProcessEnv, broker: Arc<dyn PermissionBroker>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_PERMISSIONS_BROKER), broker)
}

pub type RequestObject = Arc<Mutex<PermissionRequest>>;

pub struct PermissionsHost;

impl HasData for PermissionsHost {
    type Data<'a> = PermissionsView<'a>;
}

pub struct PermissionsView<'a>(pub &'a mut ProcessHandle);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:permissions-host;
            world host {
                import waos:permissions/broker@0.1.0;
            }
        ",
        path: ["wit/waos-permissions"],
        imports: {
            default: trappable,
        },
        with: {
            "waos:permissions/broker.request": super::RequestObject,
        },
    });
}

use bindings::waos::permissions::broker;

pub struct PermissionsBridge;

impl Interface for PermissionsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        broker::add_to_linker::<WasmProcess, PermissionsHost>(linker, |wp| {
            PermissionsView(wp.process_mut())
        })
    }
}

impl broker::Host for PermissionsView<'_> {}

impl broker::HostRequest for PermissionsView<'_> {
    fn new(&mut self, capability: String) -> wasmtime::Result<Resource<RequestObject>> {
        let req = Arc::new(Mutex::new(PermissionRequest::new(capability)));
        Ok(self.0.resource_add(req)?)
    }

    fn set_reason(&mut self, req: Resource<RequestObject>, reason: String) -> wasmtime::Result<()> {
        let req = self.0.resource_get(&req)?;
        req.lock().unwrap_or_else(|p| p.into_inner()).reason = Some(reason);
        Ok(())
    }

    fn set_option(
        &mut self,
        req: Resource<RequestObject>,
        key: String,
        value: String,
    ) -> wasmtime::Result<()> {
        let req = self.0.resource_get(&req)?;
        req.lock()
            .unwrap_or_else(|p| p.into_inner())
            .options
            .insert(key, value);
        Ok(())
    }

    fn drop(&mut self, req: Resource<RequestObject>) -> wasmtime::Result<()> {
        self.0.resource_close(req)?;
        Ok(())
    }
}

impl<T: Send + 'static> broker::HostWithStore<T> for PermissionsHost {
    async fn request_capability(
        accessor: &Accessor<T, Self>,
        req: Resource<RequestObject>,
    ) -> wasmtime::Result<Result<Vec<String>, String>> {
        let (process, broker, request) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let proc = access.get().0;
            let req_obj = proc.resource_get(&req)?;
            let request = req_obj.lock().unwrap_or_else(|p| p.into_inner()).clone();
            proc.resource_close(req)?;
            let broker = proc
                .namespace()
                .get::<dyn PermissionBroker>(&Namespace::service_path(CAP_PERMISSIONS_BROKER));
            Ok((proc.clone(), broker, request))
        })?;

        let Some(broker) = broker else {
            return Ok(Err("permission broker not available".to_owned()));
        };

        let result = broker
            .request(&process, &request)
            .await
            .map_err(|e| e.to_string());
        Ok(result)
    }
}
