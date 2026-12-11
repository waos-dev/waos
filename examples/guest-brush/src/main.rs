//! Real Bash-compatible shell (`waos-dev/brush`) running natively on WaOS 4 (`wasm32-wasip3`).
//!
//! - Uses `/bin` (`PackageBinDir` projection) via `$PATH=/bin` for command lookup and Tab completion.
//! - Uses `waos:kernel/{process,pipe}` for process spawning and pipelines.
//! - Uses `waos:fs/handles` for file redirections (`>`, `>>`, `<`).
//! - Uses `waos:terminal/control` + `brush-interactive::VtInputBackend` when running on a TTY.

mod files;
mod launcher;
mod pipes;
mod tasks;
mod terminal;

use std::io::{self, BufRead, Write};
use std::sync::Arc;

use brush_builtins::{BuiltinSet, ShellBuilderExt};
use brush_core::extensions::{DefaultErrorFormatter, ShellExtensionsImpl};
use brush_core::{ExecutionParameters, Shell, SourceInfo};
use brush_interactive::{InteractiveOptions, InteractiveShell, VtInputBackend};

use crate::launcher::Launcher;
use crate::tasks::WitTaskSpawner;
use crate::terminal::WaOsTerminal;
use crate::waos::kernel::namespace;
use crate::waos::permissions::broker::{self, Request};
use crate::waos::terminal::control;

wit_bindgen::generate!({
    inline: "
        package waos:brush;
        world brush {
            import wasi:filesystem/types@0.3.0;
            import wasi:filesystem/preopens@0.3.0;
            import waos:fs/handles@0.1.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
            import waos:kernel/pipe@0.1.0;
            import waos:kernel/process@0.1.0;
            import waos:permissions/broker@0.1.0;
            import waos:terminal/control@0.1.0;
        }
    ",
    path: [
        "../../bridges/wasi-fs/wit/wasi-clocks",
        "../../bridges/wasi-fs/wit/wasi-filesystem",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/wasi-fs/wit/waos-fs",
        "../../bridges/waos-permissions/wit/waos-permissions",
        "../../bridges/waos-terminal/wit/waos-terminal",
    ],
    world: "waos:brush/brush",
    generate_all,
    sync: [
        "wasi:filesystem/types@0.3.0#[method]descriptor.open-at",
        "waos:kernel/pipe@0.1.0#[method]reader.read",
        "waos:kernel/pipe@0.1.0#[method]writer.write",
        "waos:kernel/process@0.1.0#spawn",
    ],
});

type Extensions = ShellExtensionsImpl<DefaultErrorFormatter, Launcher, WitTaskSpawner>;

fn main() {
    let local = tokio::task::LocalSet::new();
    let code = wit_bindgen::block_on(local.run_until(run()));
    std::process::exit(i32::from(code));
}

async fn run() -> u8 {
    if let Err(err) = ensure_capability("packages.read", "discover installed commands").await {
        eprintln!("brush: {err}");
        return 1;
    }
    if let Err(err) = ensure_capability("process.spawn", "launch commands from shell").await {
        eprintln!("brush: {err}");
        return 1;
    }

    if let Ok(pwd) = std::env::var("PWD")
        && !pwd.is_empty()
    {
        let _ = std::env::set_current_dir(&pwd);
    }

    let args: Vec<String> = std::env::args().collect();
    let show_prompt = !args.iter().any(|a| a == "--no-prompt");
    let command_arg = args
        .iter()
        .position(|a| a == "-c")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let has_tty = control::get_size().is_some();

    let mut shell = match Shell::builder_with_extensions::<Extensions>()
        .default_builtins(BuiltinSet::BashMode)
        .interactive(command_arg.is_none() && show_prompt)
        .shell_name("brush".to_owned())
        .process_launcher(Launcher)
        .build()
        .await
    {
        Ok(shell) => shell,
        Err(err) => {
            eprintln!("brush: failed to initialize shell: {err}");
            return 1;
        }
    };

    // Ensure PATH includes `/bin` (projected from PackageStore).
    let _ = shell
        .run_string(
            "export PATH=\"${PATH:-/bin}\"",
            &SourceInfo::from("init"),
            &ExecutionParameters::default(),
        )
        .await;

    if let Some(script) = command_arg {
        let params = ExecutionParameters::default();
        return match shell
            .run_string(script, &SourceInfo::from("-c"), &params)
            .await
        {
            Ok(res) => res.exit_code.into(),
            Err(err) => {
                eprintln!("brush: {err}");
                1
            }
        };
    }

    if has_tty && show_prompt {
        return run_interactive_vt(shell).await;
    }

    run_line_loop(shell, show_prompt).await
}

async fn run_interactive_vt(shell: Shell<Extensions>) -> u8 {
    let shell = Arc::new(tokio::sync::Mutex::new(shell));
    let mut input = VtInputBackend::new(WaOsTerminal);
    input.install_key_bindings(&mut *shell.lock().await);
    let options = InteractiveOptions::default();
    let mut interactive = match InteractiveShell::new(&shell, &mut input, &options) {
        Ok(sh) => sh,
        Err(err) => {
            eprintln!("brush: interactive init failed: {err}");
            return 1;
        }
    };
    if let Err(err) = interactive.run_interactively().await {
        eprintln!("brush: {err}");
        return 1;
    }
    shell.lock().await.last_exit_status()
}

async fn run_line_loop(mut shell: Shell<Extensions>, show_prompt: bool) -> u8 {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut line = String::new();
    loop {
        if show_prompt {
            let _ = write!(io::stdout(), "brush$ ");
            let _ = io::stdout().flush();
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) => {
                eprintln!("brush: read error: {err}");
                return 1;
            }
        }
        if line.trim().is_empty() {
            continue;
        }
        let params = ExecutionParameters::default();
        match shell
            .run_string(line.clone(), &SourceInfo::from("stdin"), &params)
            .await
        {
            Ok(res) => {
                if res.is_exit() {
                    return res.exit_code.into();
                }
            }
            Err(err) => {
                eprintln!("brush: {err}");
            }
        }
    }

    shell.last_exit_status()
}

async fn ensure_capability(capability: &str, reason: &str) -> Result<(), String> {
    let svc_path = format!("/svc/{capability}");
    if namespace::get_handle(&svc_path).is_some() {
        return Ok(());
    }
    let req = Request::new(capability);
    req.set_reason(reason);
    broker::request_capability(req)
        .await
        .map(|_| ())
        .map_err(|err| format!("capability `{capability}` denied: {err}"))
}
