//! Guest-side WebAssembly SDK (`wasdk`) for WaOS4.
//!
//! Public API layout (see `sdk/wasdk/README.md` for design rules):
//! - Top-level `wasdk::*`: portable platform WIT bindings (`views`, `windows`, `screens`, `fonts`,
//!   `gpu`, `audio`, `clipboard`, `data_transfer`, `file_picker`, `file_watcher`, `opener`,
//!   `system`, `filesystem`, `preopens`, `http`, `sockets`, `monotonic_clock`), Rust ergonomics
//!   (`keys`, `process`), and async runtime helpers (`#[wasdk::main]`, `spawn`, `block_on`, `sleep`,
//!   stream/future handles).
//! - [`os`]: low-level WaOS OS-specific WIT bindings (`waos:kernel/*`, `waos:permissions/broker`,
//!   `waos:terminal/*`, `waos:views/handles`, `waos:gpu/surface-handles`).

pub mod keys;
pub mod process;
pub mod stream;
pub mod views;

wit_bindgen::generate!({
    inline: "
        package wasdk:guest-sdk;
        world sdk {
            import wasi:clocks/monotonic-clock@0.3.0;
            import wasi:filesystem/types@0.3.0;
            import wasi:filesystem/preopens@0.3.0;
            import wasi:http/types@0.3.0;
            import wasi:http/client@0.3.0;
            import wasi:sockets/types@0.3.0;
            import wasi:sockets/ip-name-lookup@0.3.0;
            import wasdk:file-watcher/watcher@0.1.0;
            import waos:fs/handles@0.1.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
            import waos:kernel/pipe@0.1.0;
            import waos:kernel/process@0.1.0;
            import waos:packages/store@0.1.0;
            import waos:permissions/broker@0.1.0;
            import waos:terminal/tty@0.1.0;
            import waos:terminal/pty@0.1.0;
            import wasdk:views/windows@0.2.0;
            import wasdk:views/screens@0.2.0;
            import wasdk:views/views@0.2.0;
            import waos:views/handles@0.1.0;
            import wasdk:fonts/fonts@0.1.0;
            import wasdk:lifecycle/lifecycle@0.1.0;
            import wasdk:system/system@0.1.0;
            import wasdk:data-transfer/transfer@0.1.0;
            import wasdk:clipboard/clipboard@0.1.0;
            import wasdk:file-picker/picker@0.1.0;
            import wasdk:opener/opener@0.1.0;
            import wasdk:audio/audio@1.0.0;
            import wasdk:gpu/types@1.0.0;
            import wasdk:gpu/gpu@1.0.0;
            import waos:gpu/surface-handles@0.1.0;
        }
    ",
    path: [
        "../../bridges/wasi-clocks/wit/wasi-clocks",
        "../../bridges/wasi-fs/wit/wasi-filesystem",
        "../../bridges/wasi-http/wit/wasi-http",
        "../../bridges/wasi-sockets/wit/wasi-sockets",
        "../../bridges/waos-file-watcher/wit/wasdk-file-watcher",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/wasi-fs/wit/waos-fs",
        "../../bridges/waos-packages/wit/waos-packages",
        "../../bridges/waos-permissions/wit/waos-permissions",
        "../../bridges/waos-terminal/wit/waos-terminal",
        "../../bridges/waos-views/wit/wasdk-views",
        "../../bridges/waos-views/wit/waos-views-handles",
        "../../bridges/waos-fonts/wit/wasdk-fonts",
        "../../bridges/waos-lifecycle/wit/wasdk-lifecycle",
        "../../bridges/waos-system/wit/wasdk-system",
        "../../bridges/waos-data-transfer/wit/wasdk-data-transfer",
        "../../bridges/waos-clipboard/wit/wasdk-clipboard",
        "../../bridges/waos-file-picker/wit/wasdk-file-picker",
        "../../bridges/waos-opener/wit/wasdk-opener",
        "../../bridges/waos-audio/wit/wasdk-audio",
        "../../bridges/waos-gpu/wit/wasdk-gpu",
        "../../bridges/waos-gpu/wit/waos-gpu-surface",
    ],
    generate_all,
    sync: [
        "import:wasdk:gpu/gpu@1.0.0#[method]device.poll",
        "import:wasdk:gpu/gpu@1.0.0#[method]device.pop-error-scope",
    ],
});

// Portable platform WIT interfaces (`wasdk:*` & `wasi:*`).
pub use wasdk::audio::audio;
pub use wasdk::clipboard::clipboard;
pub use wasdk::data_transfer::transfer as data_transfer;
pub use wasdk::file_picker::picker as file_picker;
pub use wasdk::file_watcher::watcher as file_watcher;
pub use wasdk::fonts::fonts;
pub use wasdk::gpu::gpu;
pub use wasdk::gpu::types as gpu_types;
pub use wasdk::lifecycle::lifecycle;
pub use wasdk::opener::opener;
pub use wasdk::system::system;
pub use wasdk::views::screens;
pub use wasdk::views::windows;
pub use wasi::clocks::monotonic_clock;
pub use wasi::filesystem::preopens;
pub use wasi::filesystem::types as filesystem;
pub use wasi::http;
pub use wasi::sockets;

// Async runtime entry points and Component Model stream/future handles.
pub use wasdk_macros::main;
pub use wit_bindgen::rt::async_support::{
    FutureReader, FutureWriter, StreamReader, StreamResult, StreamWriter, block_on,
    spawn_local as spawn, yield_async, yield_blocking,
};

/// Low-level WaOS OS-specific WIT bindings (`waos:*`), mirroring the WIT package hierarchy
/// (`waos:<domain>/<interface>` -> `wasdk::os::<domain>::<interface>`).
///
/// Ordinary applications should prefer the higher-level modules at the crate root (such as
/// [`views::View::surface`] and [`process::Command`]); system tools and custom adapters can reach
/// the raw WaOS kernel, filesystem handle, package store, permission broker, terminal, and
/// handle-bridge interfaces here.
pub use crate::waos as os;

/// Suspends the current guest task for `duration` using `wasi:clocks/monotonic-clock`.
pub async fn sleep(duration: std::time::Duration) {
    let nanos = duration.as_nanos().min(u128::from(u64::MAX)) as u64;
    wasi::clocks::monotonic_clock::wait_for(nanos).await;
}

/// Hidden runtime entry helpers expanded by `#[wasdk::main]`.
#[doc(hidden)]
pub mod __entry {
    use std::fmt::Display;
    use std::future::Future;
    use std::io::Write;

    pub trait ProgramOutcome {
        fn exit(self, name: &str) -> !;
    }

    impl ProgramOutcome for () {
        fn exit(self, _name: &str) -> ! {
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
    }

    impl<E: Display> ProgramOutcome for Result<(), E> {
        fn exit(self, name: &str) -> ! {
            let _ = std::io::stdout().flush();
            match self {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("{name}: {error}");
                    std::process::exit(1);
                }
            }
        }
    }

    pub fn run_program<F, O>(program: fn() -> F, name: &str)
    where
        F: Future<Output = O>,
        O: ProgramOutcome,
    {
        // Terminate the component inside the main task once `program()` completes so detached
        // `wasdk::spawn` background tasks (e.g. global file watchers) cannot keep `block_on`
        // alive forever after `main` returns, matching standard OS process exit semantics.
        crate::block_on(async move {
            program().await.exit(name);
        });
    }
}
