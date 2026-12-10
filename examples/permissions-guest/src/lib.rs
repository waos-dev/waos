//! Guest component exercising dynamic permission requests (`waos:permissions/broker@0.1.0`),
//! `Namespace` presence checks (`waos:kernel/namespace@0.1.0`), package listing
//! (`waos:packages/store@0.1.0`), and spawning a `pkg://` target after approval.

use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

wit_bindgen::generate!({
    inline: "
        package waos:permissions-demo;
        world permissions-demo {
            import wasi:cli/stdout@0.3.0;
            import waos:kernel/handles@0.1.0;
            import waos:kernel/namespace@0.1.0;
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
    world: "waos:permissions-demo/permissions-demo",
    generate_all,
});

use waos::kernel::namespace;
use waos::kernel::process::{self, ExitStatus, SpawnConfig};
use waos::packages::store;
use waos::permissions::broker::{self, Request};
use wasi::cli::stdout;

struct PermissionsApp;

impl exports::wasi::cli::run::Guest for PermissionsApp {
    async fn run() -> Result<(), ()> {
        // 1. Before requesting permission, `/svc/packages.read` is absent and listing fails.
        if namespace::get_handle("/svc/packages.read").is_some() {
            return Err(());
        }
        if store::list_packages().await.is_ok() {
            return Err(());
        }

        // 2. Request `"packages.read"` dynamically via the extensible `request` resource.
        let req = Request::new("packages.read");
        req.set_reason("list installed apps");
        req.set_option("scope", "all");

        match broker::request_capability(req).await {
            Err(_) => {
                // Denied: capability must remain absent and listing must still fail.
                if namespace::get_handle("/svc/packages.read").is_some() {
                    return Err(());
                }
                if store::list_packages().await.is_ok() {
                    return Err(());
                }
                write_stdout(b"DENIED\n").await?;
                return Ok(());
            }
            Ok(bound_path) => {
                if bound_path != "/svc/packages.read" {
                    return Err(());
                }
                if namespace::get_handle(&bound_path).is_none() {
                    return Err(());
                }
            }
        }

        // 3. Now `list_packages` succeeds using the dynamically bound capability.
        let pkgs = store::list_packages().await.map_err(|_| ())?;
        let ids: Vec<String> = pkgs.into_iter().map(|p| p.id).collect();
        write_stdout(format!("PACKAGES:{}\n", ids.join(",")).as_bytes()).await?;

        // 4. Request `"process.spawn"` and launch `pkg://demo`.
        let spawn_req = Request::new("process.spawn");
        spawn_req.set_reason("launch demo package");
        let spawn_path = broker::request_capability(spawn_req).await.map_err(|_| ())?;
        if spawn_path != "/svc/process.spawn" {
            return Err(());
        }

        let mut owned = Vec::new();
        for path in namespace::list_paths() {
            if matches!(
                path.as_str(),
                "/svc/process.spawn" | "/svc/packages.read" | "/svc/permissions.broker"
            ) {
                continue;
            }
            if let Some(handle) = namespace::get_handle(&path) {
                owned.push((path, handle));
            }
        }
        let ns_entries: Vec<(String, &waos::kernel::handles::Handle)> =
            owned.iter().map(|(p, h)| (p.clone(), h)).collect();
        let config = SpawnConfig {
            name: "demo".to_owned(),
            args: vec!["demo".to_owned()],
            env: Vec::new(),
            namespace: ns_entries,
        };
        let child = process::spawn("pkg://demo".to_owned(), config)
            .await
            .map_err(|_| ())?;
        match child.wait().await {
            ExitStatus::Exited(0) => {
                write_stdout(b"SPAWNED:ok\n").await?;
                Ok(())
            }
            _ => Err(()),
        }
    }
}

async fn write_stdout(bytes: &[u8]) -> Result<(), ()> {
    let (mut writer, reader) = wit_stream::new::<u8>();
    let mut send = pin!(stdout::write_via_stream(reader));
    let mut write = pin!(async move {
        writer.write_all(bytes.to_vec()).await;
        drop(writer);
    });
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

    send_res.unwrap().map_err(|_| ())
}

export!(PermissionsApp);
