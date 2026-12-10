//! Minimal interactive WaOS shell (`pkg://sh`).
//!
//! Exercises the full WaOS capability stack end-to-end:
//! - Requests `"packages.read"` (which also mounts `/fs/bin`) and `"process.spawn"` dynamically.
//! - Launches commands directly via `bin://<cmd>` (or explicit `pkg://...`).
//! - Runs multi-stage pipelines (`cmd1 | cmd2`) wired with kernel `pipe()` and least-privilege
//!   handle forwarding via `waos:kernel/{handles,namespace,pipe,process}`.

wit_bindgen::generate!({
    inline: "
        package waos:sh;
        world sh {
            import wasi:cli/environment@0.3.0;
            import wasi:cli/stdin@0.3.0;
            import wasi:cli/stdout@0.3.0;
            import wasi:cli/stderr@0.3.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
            import waos:kernel/pipe@0.1.0;
            import waos:kernel/process@0.1.0;
            import waos:permissions/broker@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/waos-permissions/wit/waos-permissions",
    ],
    world: "waos:sh/sh",
    generate_all,
});

use waos::kernel::handles::Handle;
use waos::kernel::namespace;
use waos::kernel::pipe;
use waos::kernel::process::{self, Child, ExitStatus, SpawnConfig};
use waos::permissions::broker::{self, Request};
use wasi::cli::{environment, stderr, stdin, stdout};

struct ShellApp;

impl exports::wasi::cli::run::Guest for ShellApp {
    async fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        let show_prompt = !args.iter().any(|a| a == "--no-prompt");

        ensure_capability("packages.read", "discover installed commands").await?;
        ensure_capability("process.spawn", "launch commands from shell").await?;

        let (mut stdin_stream, _done) = stdin::read_via_stream();

        loop {
            if show_prompt {
                let _ = write_stdout(b"waos> ").await;
            }
            let Some(line) = read_line(&mut stdin_stream).await else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "exit" {
                break;
            }
            if trimmed == "help" {
                let _ = write_stdout(
                    b"built-ins: help, exit\ncommands: run `ls /bin` to list installed commands\n",
                )
                .await;
                continue;
            }

            if let Err(msg) = run_pipeline(trimmed).await {
                let _ = write_stderr(format!("sh: {msg}\n").as_bytes()).await;
            }
        }
        Ok(())
    }
}

async fn ensure_capability(capability: &str, reason: &str) -> Result<(), ()> {
    let svc_path = format!("/svc/{capability}");
    if namespace::get_handle(&svc_path).is_some() {
        return Ok(());
    }
    let req = Request::new(capability);
    req.set_reason(reason);
    match broker::request_capability(req).await {
        Ok(_) => Ok(()),
        Err(err) => {
            let _ = write_stderr(format!("sh: capability `{capability}` denied: {err}\n").as_bytes())
                .await;
            Err(())
        }
    }
}

async fn run_pipeline(line: &str) -> Result<(), String> {
    let stages: Vec<Vec<String>> = line
        .split('|')
        .map(|s| s.split_whitespace().map(str::to_owned).collect())
        .collect();
    if stages.iter().any(|s| s.is_empty()) {
        return Err("empty pipeline stage".to_owned());
    }

    // Create N - 1 kernel pipes connecting stage i stdout -> stage i+1 stdin.
    let mut pipes: Vec<(Option<Handle>, Option<Handle>)> = Vec::with_capacity(stages.len() - 1);
    for _ in 0..stages.len().saturating_sub(1) {
        let (writer, reader) = pipe::create_pipe();
        let w = writer.to_handle();
        let r = reader.to_handle();
        drop(writer);
        drop(reader);
        pipes.push((Some(w), Some(r)));
    }

    let mut children: Vec<(String, Child)> = Vec::with_capacity(stages.len());
    for (idx, argv) in stages.iter().enumerate() {
        let cmd_name = &argv[0];
        let url = resolve_command(cmd_name);

        let stdin_handle = if idx == 0 {
            namespace::get_handle("/svc/cli.stdin")
        } else {
            pipes[idx - 1].1.take()
        };
        let stdout_handle = if idx + 1 == stages.len() {
            namespace::get_handle("/svc/cli.stdout")
        } else {
            pipes[idx].0.take()
        };

        let child = spawn_stage(&url, argv, stdin_handle, stdout_handle).await?;
        children.push((cmd_name.clone(), child));
    }

    // Drop any leftover pipe handles in parent so EOF propagates cleanly.
    drop(pipes);

    for (cmd_name, child) in children {
        match child.wait().await {
            ExitStatus::Exited(0) => {}
            ExitStatus::Exited(code) => {
                let _ = write_stderr(format!("sh: `{cmd_name}` exited with {code}\n").as_bytes())
                    .await;
            }
            ExitStatus::Killed => {
                let _ = write_stderr(format!("sh: `{cmd_name}` was killed\n").as_bytes()).await;
            }
            ExitStatus::Crashed(reason) => {
                let _ =
                    write_stderr(format!("sh: `{cmd_name}` crashed: {reason}\n").as_bytes()).await;
            }
        }
    }
    Ok(())
}

fn resolve_command(name: &str) -> String {
    if name.starts_with("pkg://") || name.starts_with("bin://") {
        return name.to_owned();
    }
    let bare = name.strip_prefix("/bin/").unwrap_or(name);
    format!("bin://{bare}")
}

async fn spawn_stage(
    url: &str,
    argv: &[String],
    stdin_handle: Option<Handle>,
    stdout_handle: Option<Handle>,
) -> Result<Child, String> {
    let mut owned: Vec<(String, Handle)> = Vec::new();
    for path in namespace::list_paths() {
        if !should_forward_to_child(&path) {
            continue;
        }
        if let Some(h) = namespace::get_handle(&path) {
            owned.push((path, h));
        }
    }
    if let Some(h) = stdin_handle {
        owned.push(("/svc/cli.stdin".to_owned(), h));
    }
    if let Some(h) = stdout_handle {
        owned.push(("/svc/cli.stdout".to_owned(), h));
    }

    let ns_entries: Vec<(String, &Handle)> = owned.iter().map(|(p, h)| (p.clone(), h)).collect();
    let config = SpawnConfig {
        name: argv[0].clone(),
        args: argv.to_vec(),
        env: Vec::new(),
        namespace: ns_entries,
    };
    process::spawn(url.to_owned(), config).await
}

fn should_forward_to_child(path: &str) -> bool {
    if path == "/pkg" {
        return false;
    }
    if !path.starts_with("/svc/") {
        return true;
    }
    matches!(
        path,
        "/svc/cli.stderr"
            | "/svc/clocks.monotonic"
            | "/svc/clocks.system"
            | "/svc/random.source"
    )
}

async fn read_line(stream: &mut wit_bindgen::StreamReader<u8>) -> Option<String> {
    let mut line = Vec::new();
    while let Some(byte) = stream.next().await {
        line.push(byte);
        if byte == b'\n' {
            return Some(String::from_utf8_lossy(&line).into_owned());
        }
    }
    if line.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&line).into_owned())
    }
}

async fn write_stdout(bytes: &[u8]) -> Result<(), String> {
    let (mut writer, reader) = wit_stream::new::<u8>();
    let done = stdout::write_via_stream(reader);
    writer.write_all(bytes.to_vec()).await;
    drop(writer);
    done.await
        .map_err(|e| format!("stdout write failed: {e:?}"))
}

async fn write_stderr(bytes: &[u8]) -> Result<(), String> {
    let (mut writer, reader) = wit_stream::new::<u8>();
    let done = stderr::write_via_stream(reader);
    writer.write_all(bytes.to_vec()).await;
    drop(writer);
    done.await
        .map_err(|e| format!("stderr write failed: {e:?}"))
}

export!(ShellApp);
