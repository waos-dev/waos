//! Parent Wasm component demonstrating:
//! 1. Creating a kernel pipe and wiring its write end to a child's `/svc/cli.stdout`.
//! 2. Opening a read-only subdirectory from `/home` and exporting it via `export-descriptor`
//!    as the child's `/fs/home` (capability attenuation across `spawn`).
//! 3. Reading the child's stdout from the pipe until EOF (triggered when child exits).

wit_bindgen::generate!({
    inline: "
        package waos:pipe-parent;
        world pipe-parent {
            import wasi:cli/stdout@0.3.0;
            import wasi:filesystem/types@0.3.0;
            import wasi:filesystem/preopens@0.3.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
            import waos:kernel/pipe@0.1.0;
            import waos:kernel/process@0.1.0;
            import waos:fs/handles@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/wasi-fs/wit/wasi-clocks",
        "../../bridges/wasi-fs/wit/wasi-filesystem",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/wasi-fs/wit/waos-fs",
    ],
    world: "waos:pipe-parent/pipe-parent",
    generate_all,
});

use waos::fs::handles as fs_handles;
use waos::kernel::handles::Handle;
use waos::kernel::namespace;
use waos::kernel::pipe;
use waos::kernel::process::{self, ExitStatus, SpawnConfig};
use wasi::cli::stdout;
use wasi::filesystem::preopens;
use wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};

struct PipeParent;

impl exports::wasi::cli::run::Guest for PipeParent {
    async fn run() -> Result<(), ()> {
        let (tx, rx) = pipe::create_pipe();
        let child_stdout = tx.to_handle();
        drop(tx);

        // Attenuate our RW `/home` down to a READ-ONLY handle on `/home/sub`.
        let (home, _) = preopens::get_directories()
            .into_iter()
            .find(|(_, p)| p == "/home")
            .ok_or(())?;
        let ro_sub = home
            .open_at(
                PathFlags::empty(),
                "sub".to_owned(),
                OpenFlags::DIRECTORY,
                DescriptorFlags::READ,
            )
            .await
            .map_err(|_| ())?;
        let child_home = fs_handles::export_descriptor(&ro_sub);
        drop(ro_sub);

        let mut forwarded: Vec<(String, Handle)> = vec![
            ("/svc/cli.stdout".to_owned(), child_stdout),
            ("/fs/home".to_owned(), child_home),
        ];
        for path in [
            "/svc/cli.stderr",
            "/svc/clocks.monotonic",
            "/svc/clocks.system",
            "/svc/random.source",
        ] {
            if let Some(h) = namespace::get_handle(path) {
                forwarded.push((path.to_owned(), h));
            }
        }

        let ns: Vec<(String, &Handle)> = forwarded.iter().map(|(p, h)| (p.clone(), h)).collect();
        let child = process::spawn(
            "wasm://demo".to_owned(),
            SpawnConfig {
                name: "demo-child".to_owned(),
                namespace: ns,
                args: vec!["demo-child".to_owned()],
                env: vec![],
            },
        )
        .await
        .map_err(|_| ())?;

        // Drop parent's handle duplicates so the child holds the only remaining pipe write end.
        drop(forwarded);

        // Stream child's stdout from the pipe until EOF.
        let mut captured = Vec::new();
        loop {
            let chunk = rx.read(4096).await.map_err(|_| ())?;
            if chunk.is_empty() {
                break;
            }
            captured.extend_from_slice(&chunk);
        }

        let status = child.wait().await;
        let text = String::from_utf8_lossy(&captured);
        write_stdout(&format!("[parent] child status={status:?}\n{text}")).await;

        // Child tried to write into its attenuated read-only `/home`, so it must fail with ReadOnly.
        if matches!(status, ExitStatus::Exited(1)) && text.contains("ErrorCode::ReadOnly") {
            Ok(())
        } else {
            Err(())
        }
    }
}

async fn write_stdout(text: &str) {
    use std::future::{Future, poll_fn};
    use std::pin::pin;
    use std::task::Poll;

    let (mut writer, stream) = wit_stream::new::<u8>();
    let bytes = text.as_bytes().to_vec();
    let mut send = pin!(async move {
        writer.write_all(bytes).await;
    });
    let mut recv = pin!(stdout::write_via_stream(stream));
    let (mut s_done, mut r_done) = (false, false);

    poll_fn(|cx| {
        if !s_done && send.as_mut().poll(cx).is_ready() {
            s_done = true;
        }
        if !r_done && recv.as_mut().poll(cx).is_ready() {
            r_done = true;
        }
        if s_done && r_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

export!(PipeParent);
