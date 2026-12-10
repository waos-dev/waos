//! WIT bridge for `waos:packages/store@0.1.0`.

use std::sync::Arc;

use waos_cap_packages::{CAP_PACKAGES_READ, PackageManifest, PackageStore, Presentation};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{Accessor, HasData, Linker};

/// Binds a `PackageStore` capability at `/svc/packages.read`.
pub fn with_package_store(env: ProcessEnv, store: Arc<dyn PackageStore>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_PACKAGES_READ), store)
}

pub struct PackagesHost;

impl HasData for PackagesHost {
    type Data<'a> = PackagesView<'a>;
}

pub struct PackagesView<'a>(pub &'a mut ProcessHandle);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:packages-host;
            world host {
                import waos:packages/store@0.1.0;
            }
        ",
        path: ["wit/waos-packages"],
        imports: {
            default: trappable,
        },
    });
}

use bindings::waos::packages::store::{self, ComponentInfo, PackageInfo};

pub struct PackagesBridge;

impl Interface for PackagesBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        store::add_to_linker::<WasmProcess, PackagesHost>(linker, |wp| {
            PackagesView(wp.process_mut())
        })
    }
}

impl store::Host for PackagesView<'_> {}

impl<T: Send + 'static> store::HostWithStore<T> for PackagesHost {
    async fn list_packages(
        accessor: &Accessor<T, Self>,
    ) -> wasmtime::Result<Result<Vec<PackageInfo>, String>> {
        let store = accessor.with(|mut access| {
            access
                .get()
                .0
                .namespace()
                .get::<dyn PackageStore>(&Namespace::service_path(CAP_PACKAGES_READ))
        });
        let Some(store) = store else {
            return Ok(Err("package store capability not granted".to_owned()));
        };

        let result = store
            .list()
            .await
            .map(|manifests| manifests.into_iter().map(to_package_info).collect())
            .map_err(|e| e.to_string());
        Ok(result)
    }
}

fn to_package_info(manifest: PackageManifest) -> PackageInfo {
    let components = manifest
        .components
        .into_iter()
        .map(|(name, spec)| ComponentInfo {
            name,
            runner: spec.runner,
            presentation: match spec.presentation {
                Presentation::Terminal => "terminal".to_owned(),
                Presentation::Window => "window".to_owned(),
            },
        })
        .collect();
    PackageInfo {
        id: manifest.id,
        name: manifest.name,
        default_component: manifest.default,
        components,
    }
}
