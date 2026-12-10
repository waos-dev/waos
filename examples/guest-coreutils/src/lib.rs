//! Multi-command WASI 0.3 coreutils component (`echo`, `cat`, `ls`), dispatched by `args[0]`.
//! Packaged as a multi-component WaOS package (`pkg://coreutils#echo`, `#cat`, `#ls`).

use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

wit_bindgen::generate!({
    inline: "
        package waos:coreutils;
        world coreutils {
            import wasi:cli/environment@0.3.0;
            import wasi:cli/stdin@0.3.0;
            import wasi:cli/stdout@0.3.0;
            import wasi:cli/stderr@0.3.0;
            import wasi:filesystem/types@0.3.0;
            import wasi:filesystem/preopens@0.3.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/wasi-fs/wit/wasi-clocks",
        "../../bridges/wasi-fs/wit/wasi-filesystem",
    ],
    world: "waos:coreutils/coreutils",
    generate_all,
});

use wasi::cli::{environment, stderr, stdin, stdout};
use wasi::filesystem::preopens;
use wasi::filesystem::types::{Descriptor, DescriptorFlags, DescriptorType, OpenFlags, PathFlags};

struct Coreutils;

impl exports::wasi::cli::run::Guest for Coreutils {
    async fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        let cmd = args.first().map(String::as_str).unwrap_or("");
        let rest = if args.len() > 1 { &args[1..] } else { &[] };

        let result = match cmd {
            "echo" => run_echo(rest).await,
            "cat" => run_cat(rest).await,
            "ls" => run_ls(rest).await,
            other => Err(format!("unknown coreutils command `{other}`")),
        };

        if let Err(msg) = result {
            let _ = write_stderr(format!("{cmd}: {msg}\n").as_bytes()).await;
            return Err(());
        }
        Ok(())
    }
}

async fn run_echo(args: &[String]) -> Result<(), String> {
    let mut line = args.join(" ");
    line.push('\n');
    write_stdout(line.as_bytes()).await
}

async fn run_cat(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        let (stream, done) = stdin::read_via_stream();
        let bytes = stream.collect().await;
        done.await.map_err(|e| format!("stdin read failed: {e:?}"))?;
        if !bytes.is_empty() {
            write_stdout(&bytes).await?;
        }
        return Ok(());
    }

    let dirs = preopens::get_directories();
    for path in args {
        let (root, rel) = resolve_preopen(&dirs, path)?;
        if rel.is_empty() {
            return Err(format!("`{path}` is a directory"));
        }
        let file = root
            .open_at(
                PathFlags::empty(),
                rel.to_owned(),
                OpenFlags::empty(),
                DescriptorFlags::READ,
            )
            .await
            .map_err(|e| format!("cannot open `{path}`: {e:?}"))?;
        let (stream, done) = file.read_via_stream(0);
        let bytes = stream.collect().await;
        done.await.map_err(|e| format!("read `{path}` failed: {e:?}"))?;
        if !bytes.is_empty() {
            write_stdout(&bytes).await?;
        }
    }
    Ok(())
}

async fn run_ls(args: &[String]) -> Result<(), String> {
    let dirs = preopens::get_directories();
    if args.is_empty() {
        let mut mounts: Vec<&str> = dirs.iter().map(|(_, p)| p.as_str()).collect();
        mounts.sort_unstable();
        for mount in mounts {
            write_stdout(format!("{mount}\n").as_bytes()).await?;
        }
        return Ok(());
    }

    for target in args {
        let (root, rel) = resolve_preopen(&dirs, target)?;
        let opened;
        let dir = if rel.is_empty() {
            root
        } else {
            opened = root
                .open_at(
                    PathFlags::empty(),
                    rel.to_owned(),
                    OpenFlags::DIRECTORY,
                    DescriptorFlags::READ,
                )
                .await
                .map_err(|e| format!("cannot open `{target}`: {e:?}"))?;
            &opened
        };

        let (stream, done) = dir.read_directory();
        let raw_entries = stream.collect().await;
        done.await
            .map_err(|e| format!("read_directory `{target}` failed: {e:?}"))?;
        let mut entries: Vec<String> = raw_entries
            .into_iter()
            .map(|entry| {
                let suffix = if matches!(entry.type_, DescriptorType::Directory) {
                    "/"
                } else {
                    ""
                };
                format!("{}{suffix}", entry.name)
            })
            .collect();
        entries.sort();
        for name in entries {
            write_stdout(format!("{name}\n").as_bytes()).await?;
        }
    }
    Ok(())
}

fn resolve_preopen<'a>(
    dirs: &'a [(Descriptor, String)],
    path: &'a str,
) -> Result<(&'a Descriptor, &'a str), String> {
    let normalized = path.trim_end_matches('/');
    let mut best: Option<(&Descriptor, &str, usize)> = None;
    for (desc, mount) in dirs {
        let mount_norm = mount.trim_end_matches('/');
        if normalized == mount_norm {
            best = Some((desc, "", mount_norm.len()));
            continue;
        }
        if let Some(rest) = normalized.strip_prefix(mount_norm)
            && let Some(rel) = rest.strip_prefix('/')
            && best.is_none_or(|(_, _, len)| mount_norm.len() > len)
        {
            best = Some((desc, rel, mount_norm.len()));
        }
    }
    best.map(|(d, rel, _)| (d, rel))
        .ok_or_else(|| format!("no mount covers `{path}`"))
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

export!(Coreutils);
