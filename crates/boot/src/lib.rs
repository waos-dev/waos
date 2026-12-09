//! System boot assembly: single owner of the built-in WIT bridge set linked into WaOS's Wasm
//! runner. Every host entrypoint (`waos-cli`, tests, future GUI apps) calls `wasm_runner()` so
//! no caller drifts out of sync when a new built-in bridge is added.

use waos_bridge_waos_kernel::KernelBridge;
use waos_bridge_wasi_cli::CliBridge;
use waos_bridge_wasi_clocks::ClocksBridge;
use waos_bridge_wasi_fs::FilesystemBridge;
use waos_bridge_wasi_random::RandomBridge;
use waos_runner_wasm::Runner;

/// Builds the standard WaOS Wasm `Runner` with all built-in bridges registered.
pub fn wasm_runner() -> wasmtime::Result<Runner> {
    Runner::builder()
        .interface(KernelBridge)
        .interface(FilesystemBridge)
        .interface(CliBridge)
        .interface(ClocksBridge)
        .interface(RandomBridge)
        .build()
}
