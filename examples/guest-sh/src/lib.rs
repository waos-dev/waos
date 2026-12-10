//! Minimal interactive WaOS shell (`pkg://sh`).
//!
//! Exercises the full WaOS capability stack end-to-end:
//! - Requests `"packages.read"` and `"process.spawn"` dynamically if not already bound.
//! - Discovers installed commands via `waos:packages/store@0.1.0`.
//! - Runs multi-stage pipelines (`cmd1 | cmd2`) wired with kernel `pipe()` and least-privilege
//!   handle forwarding via `waos:kernel/{handles,namespace,pipe,process}`.

use std::collections::BTreeMap;
use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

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
            import waos:packages/store@0.1.0;
            import waos:permissions/broker@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/waos-packages/wit/waos-packages",
        "../../bridges/waos-permissions/wit/waos-permissions",
    ],
    world: "waos:sh/sh",
    generate_all,
});

use waos::kernel::handles::Handle;
use waos::kernel::namespace;
use waos::kernel::pipe;
use waos::kernel::process::{self, Child, ExitStatus, SpawnConfig};
use waos::packages::store;
use waos::permissions::broker::{self, Request};
use wasi::cli::{environment, stderr, stdin, stdout};

struct ShellApp;

impl exports::wasi::cli::run::Guest for ShellApp {
    async fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        let show_prompt = !args.iter().any(|a| a == "--no-prompt");

        ensure_capability("packages.read", "discover installed commands").await?;
        ensure_capability("process.spawn", "launch commands from shell").await?;

        let commands = discover_commands().await?;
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
                print_help(&commands).await;
                continue;
            }
            if trimmed == "pkgs" {
                print_packages().await;
                continue;
            }

            if let Err(msg) = run_pipeline(trimmed, &commands).await {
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

async fn discover_commands() -> Result<BTreeMap<String, String>, ()> {
    let pkgs = store::list_packages().await.map_err(|err| {
        let _ = err;
    })?;
    let mut commands = BTreeMap::new();
    for pkg in pkgs {
        if pkg.default_component.is_some() {
            commands
                .entry(pkg.id.clone())
                .or_insert_with(|| format!("pkg://{}", pkg.id));
        }
        for comp in pkg.components {
            if comp.name != "main" {
                commands
                    .entry(comp.name.clone())
                    .or_insert_with(|| format!("pkg://{}#{}", pkg.id, comp.name));
            }
        }
    }
    Ok(commands)
}

async fn print_help(commands: &BTreeMap<String, String>) {
    let mut text = String::from("built-ins: help, pkgs, exit\ncommands:");
    for (name, url) in commands {
        text.push_str(&format!("\n  {name} -> {url}"));
    }
    text.push('\n');
    let _ = write_stdout(text.as_bytes()).await;
}

async fn print_packages() {
    match store::list_packages().await {
        Ok(pkgs) => {
            let mut out = String::new();
            for pkg in pkgs {
                let comps: Vec<String> = pkg
                    .components
                    .iter()
                    .map(|c| format!("{}({})", c.name, c.presentation))
                    .collect();
                out.push_str(&format!("{} [{}]\n", pkg.id, comps.join(", ")));
            }
            let _ = write_stdout(out.as_bytes()).await;
        }
        Err(err) => {
            let _ = write_stderr(format!("sh: failed to list packages: {err}\n").as_bytes()).await;
        }
    }
}

async fn run_pipeline(line: &str, commands: &BTreeMap<String, String>) -> Result<(), String> {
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
        let url = resolve_command(cmd_name, commands)
            .ok_or_else(|| format!("command not found: `{cmd_name}`"))?;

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

fn resolve_command(name: &str, commands: &BTreeMap<String, String>) -> Option<String> {
    if name.starts_with("pkg://") {
        return Some(name.to_owned());
    }
    commands.get(name).cloned()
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
    if path == "/fs/pkg" {
        return false;
    }
    if path.starts_with("/fs/") {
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
    let mut send = pin!(stdout::write_via_stream(reader));
    let mut write = pin!(async move {
        writer.write_all(bytes.to_vec()).await;
        drop(writer);
    });
    drive_stream_write(write.as_mut(), send.as_mut())
        .await
        .map_err(|e| format!("stdout write failed: {e:?}"))
}

async fn write_stderr(bytes: &[u8]) -> Result<(), String> {
    let (mut writer, reader) = wit_stream::new::<u8>();
    let mut send = pin!(stderr::write_via_stream(reader));
    let mut write = pin!(async move {
        writer.write_all(bytes.to_vec()).await;
        drop(writer);
    });
    drive_stream_write(write.as_mut(), send.as_mut())
        .await
        .map_err(|e| format!("stderr write failed: {e:?}"))
}

async fn drive_stream_write<W, S, E>(
    mut write: std::pin::Pin<&mut W>,
    mut send: std::pin::Pin<&mut S>,
) -> Result<(), E>
where
    W: std::future::Future<Output = ()>,
    S: std::future::Future<Output = Result<(), E>>,
{
    let mut write_done = false;
    let mut send_res = None;
    poll_fn(|cx| {
        if !write_done && write.as_mut().poll(cx).is_ready() {
            write_done = true;
        }
        if send_res.is_none()
            && let Poll::Ready(res) = send.as_mut().poll(cx)
        {
            send_res = Some(res);
        }
        if write_done && send_res.is_some() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    send_res.unwrap()
}

export!(ShellApp);
