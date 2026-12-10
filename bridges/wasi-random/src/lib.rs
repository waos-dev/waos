//! Standalone WASI 0.3 random bridge (`random`, `insecure`, `insecure-seed`).
//!
//! Projects `&mut ProcessHandle` into `RandomView<'_>` via Wasmtime's `HasData`.
//! Owns the private capability key via `with_random`.

use std::sync::Arc;

use waos_cap_random::RandomSource;
use waos_kernel::{ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{HasData, Linker};

const RANDOM_PATH: &str = "/svc/random.source";
const MAX_RANDOM_LEN: usize = 64 * 1024 * 1024;

/// Registers a randomness capability in `ProcessEnv`.
pub fn with_random(env: ProcessEnv, source: Arc<dyn RandomSource>) -> ProcessEnv {
    env.bind(RANDOM_PATH, source)
}

pub struct RandomHost;

impl HasData for RandomHost {
    type Data<'a> = RandomView<'a>;
}

pub struct RandomView<'a>(pub &'a mut ProcessHandle);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:random-host;
            world host {
                import wasi:random/random@0.3.0;
                import wasi:random/insecure@0.3.0;
                import wasi:random/insecure-seed@0.3.0;
            }
        ",
        path: ["wit/wasi-random"],
        imports: {
            default: trappable,
        },
    });
}

use bindings::wasi::random::{insecure, insecure_seed, random};

pub struct RandomBridge;

impl Interface for RandomBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        random::add_to_linker::<WasmProcess, RandomHost>(linker, |wp| {
            RandomView(wp.process_mut())
        })?;
        insecure::add_to_linker::<WasmProcess, RandomHost>(linker, |wp| {
            RandomView(wp.process_mut())
        })?;
        insecure_seed::add_to_linker::<WasmProcess, RandomHost>(linker, |wp| {
            RandomView(wp.process_mut())
        })
    }
}

impl random::Host for RandomView<'_> {
    fn get_random_bytes(&mut self, len: u64) -> wasmtime::Result<Vec<u8>> {
        read_random_bytes(self.0, len)
    }

    fn get_random_u64(&mut self) -> wasmtime::Result<u64> {
        Ok(require_random(self.0)?.next_u64())
    }
}

impl insecure::Host for RandomView<'_> {
    fn get_insecure_random_bytes(&mut self, len: u64) -> wasmtime::Result<Vec<u8>> {
        read_random_bytes(self.0, len)
    }

    fn get_insecure_random_u64(&mut self) -> wasmtime::Result<u64> {
        Ok(require_random(self.0)?.next_u64())
    }
}

impl insecure_seed::Host for RandomView<'_> {
    fn get_insecure_seed(&mut self) -> wasmtime::Result<(u64, u64)> {
        let source = require_random(self.0)?;
        Ok((source.next_u64(), source.next_u64()))
    }
}

fn require_random(process: &ProcessHandle) -> wasmtime::Result<Arc<dyn RandomSource>> {
    process
        .namespace()
        .get::<dyn RandomSource>(RANDOM_PATH)
        .ok_or_else(|| wasmtime::format_err!("process was not granted a random source"))
}

fn read_random_bytes(process: &ProcessHandle, len: u64) -> wasmtime::Result<Vec<u8>> {
    let len = usize::try_from(len)
        .ok()
        .filter(|&n| n <= MAX_RANDOM_LEN)
        .ok_or_else(|| wasmtime::format_err!("random length exceeds limit: {len}"))?;
    let source = require_random(process)?;
    let mut buf = vec![0u8; len];
    source.fill_bytes(&mut buf);
    Ok(buf)
}
