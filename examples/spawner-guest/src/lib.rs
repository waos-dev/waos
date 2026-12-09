//! Parent Wasm component exercising `waos:kernel/{handles,namespace,process}`:
//! spawns the URL passed as `args[1]`, forwarding every capability from its own namespace
//! EXCEPT `/svc/kernel.spawner` (demonstrating explicit least-privilege delegation).

wit_bindgen::generate!({
    inline: "
        package waos:spawner-demo;
        world spawner-demo {
            import wasi:cli/environment@0.3.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
            import waos:kernel/process@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-kernel/wit/waos-kernel",
    ],
    world: "waos:spawner-demo/spawner-demo",
    generate_all,
});

use waos::kernel::handles::Handle;
use waos::kernel::namespace;
use waos::kernel::process::{self, ExitStatus, SpawnConfig};
use wasi::cli::environment;

struct SpawnerApp;

impl exports::wasi::cli::run::Guest for SpawnerApp {
    async fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        let url = args.get(1).ok_or(())?.clone();

        // Collect all own namespace handles except `/svc/kernel.spawner`.
        let mut owned: Vec<(String, Handle)> = Vec::new();
        for path in namespace::list_paths() {
            if path == "/svc/kernel.spawner" {
                continue;
            }
            if let Some(handle) = namespace::get_handle(&path) {
                owned.push((path, handle));
            }
        }

        let ns_entries: Vec<(String, &Handle)> =
            owned.iter().map(|(p, h)| (p.clone(), h)).collect();

        let config = SpawnConfig {
            name: "spawned-child".to_owned(),
            namespace: ns_entries,
            args: vec!["spawned-child".to_owned()],
            env: vec![("SPAWNED_BY".to_owned(), "spawner-guest".to_owned())],
        };

        let child = process::spawn(url, config).await.map_err(|_| ())?;
        match child.wait().await {
            ExitStatus::Exited(0) => Ok(()),
            _ => Err(()),
        }
    }
}

export!(SpawnerApp);
