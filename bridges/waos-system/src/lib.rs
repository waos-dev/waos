//! WIT bridge for `wasdk:system/system@0.1.0`, gated by `/svc/system`.

use std::sync::Arc;

use waos_cap_system::{Brightness, CAP_SYSTEM, Locale, OperatingSystem, SystemHandle};
use waos_kernel::{Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess, stream_reader};
use wasmtime::component::{Access, HasData, Linker, StreamReader};

/// Binds a `SystemHandle` capability at `/svc/system`.
pub fn with_system(env: ProcessEnv, system: Arc<SystemHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_SYSTEM), system)
}

struct SystemHost;

impl HasData for SystemHost {
    type Data<'a> = SystemView<'a>;
}

struct SystemView<'a>(&'a mut WasmProcess);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:system-host;
            world host {
                import wasdk:system/system@0.1.0;
            }
        ",
        path: ["wit/wasdk-system"],
        imports: {
            "wasdk:system/system.watch-system": store | trappable,
            default: trappable,
        },
    });
}

use bindings::wasdk::system::system;

pub struct SystemBridge;

impl Interface for SystemBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        system::add_to_linker::<_, SystemHost>(linker, |wp| SystemView(wp))
    }
}

fn get_system(proc: &ProcessHandle) -> Option<Arc<SystemHandle>> {
    proc.namespace()
        .get::<SystemHandle>(&Namespace::service_path(CAP_SYSTEM))
}

impl system::Host for SystemView<'_> {
    fn os(&mut self) -> wasmtime::Result<system::OperatingSystem> {
        let os = get_system(self.0.process())
            .and_then(|s| s.os().ok())
            .unwrap_or(OperatingSystem::Other);
        Ok(to_wit_os(os))
    }

    fn platform_brightness(&mut self) -> wasmtime::Result<system::Brightness> {
        let brightness = get_system(self.0.process())
            .and_then(|s| s.brightness().ok())
            .unwrap_or_default();
        Ok(to_wit_brightness(brightness))
    }

    fn locales(&mut self) -> wasmtime::Result<Vec<system::Locale>> {
        let list = get_system(self.0.process())
            .and_then(|s| s.locales().ok())
            .unwrap_or_default();
        Ok(list.into_iter().map(to_wit_locale).collect())
    }

    fn time_zone(&mut self) -> wasmtime::Result<Option<String>> {
        Ok(get_system(self.0.process())
            .and_then(|s| s.time_zone().ok())
            .flatten())
    }
}

impl system::HostWithStore<WasmProcess> for SystemHost {
    fn watch_system(mut access: Access<WasmProcess, Self>) -> wasmtime::Result<StreamReader<()>> {
        let stream = get_system(access.get().0.process()).and_then(|s| s.subscribe_changes().ok());
        stream_reader(access, stream, |_, ()| Ok(()))
    }
}

fn to_wit_os(os: OperatingSystem) -> system::OperatingSystem {
    match os {
        OperatingSystem::Android => system::OperatingSystem::Android,
        OperatingSystem::Fuchsia => system::OperatingSystem::Fuchsia,
        OperatingSystem::Ios => system::OperatingSystem::Ios,
        OperatingSystem::Linux => system::OperatingSystem::Linux,
        OperatingSystem::Macos => system::OperatingSystem::Macos,
        OperatingSystem::Windows => system::OperatingSystem::Windows,
        OperatingSystem::Other => system::OperatingSystem::Other,
    }
}

fn to_wit_brightness(b: Brightness) -> system::Brightness {
    match b {
        Brightness::Light => system::Brightness::Light,
        Brightness::Dark => system::Brightness::Dark,
    }
}

fn to_wit_locale(l: Locale) -> system::Locale {
    system::Locale {
        language: l.language,
        script: l.script,
        region: l.region,
    }
}
