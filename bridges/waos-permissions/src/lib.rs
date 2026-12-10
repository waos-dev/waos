//! WIT bridge for `waos:permissions/broker@0.1.0`.

use std::sync::Arc;

use waos_cap_permissions::{CAP_PERMISSIONS_BROKER, PermissionBroker, PermissionRequest};
use waos_kernel::{Namespace, ProcessEnv};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker, Resource, ResourceTable};

/// Binds a `PermissionBroker` capability at `/svc/permissions.broker`.
pub fn with_permission_broker(env: ProcessEnv, broker: Arc<dyn PermissionBroker>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_PERMISSIONS_BROKER), broker)
}

#[derive(Default)]
struct PermissionsTable(ResourceTable);

pub struct PermissionsHost;

impl HasData for PermissionsHost {
    type Data<'a> = PermissionsView<'a>;
}

pub struct PermissionsView<'a>(&'a mut WasmProcess);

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
            "waos:permissions/broker.request": waos_cap_permissions::PermissionRequest,
        },
    });
}

use bindings::waos::permissions::broker;

pub struct PermissionsBridge;

impl Interface for PermissionsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        broker::add_to_linker::<_, PermissionsHost>(linker, |wp| PermissionsView(wp))
    }
}

impl broker::Host for PermissionsView<'_> {}

impl broker::HostRequest for PermissionsView<'_> {
    fn new(&mut self, capability: String) -> wasmtime::Result<Resource<PermissionRequest>> {
        Ok(self
            .0
            .state_mut::<PermissionsTable>()
            .0
            .push(PermissionRequest::new(capability))?)
    }

    fn set_reason(
        &mut self,
        req: Resource<PermissionRequest>,
        reason: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PermissionsTable>()
            .0
            .get_mut(&req)?
            .reason = Some(reason);
        Ok(())
    }

    fn set_option(
        &mut self,
        req: Resource<PermissionRequest>,
        key: String,
        value: String,
    ) -> wasmtime::Result<()> {
        self.0
            .state_mut::<PermissionsTable>()
            .0
            .get_mut(&req)?
            .options
            .insert(key, value);
        Ok(())
    }

    fn drop(&mut self, req: Resource<PermissionRequest>) -> wasmtime::Result<()> {
        self.0.state_mut::<PermissionsTable>().0.delete(req)?;
        Ok(())
    }
}

impl<T: Send + 'static> broker::HostWithStore<T> for PermissionsHost {
    async fn request_capability(
        accessor: &Accessor<T, Self>,
        req: Resource<PermissionRequest>,
    ) -> wasmtime::Result<Result<Vec<String>, String>> {
        let (process, broker, request) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let (proc, table) = access.get().0.split_mut::<PermissionsTable>();
            let request = table.0.delete(req)?;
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
