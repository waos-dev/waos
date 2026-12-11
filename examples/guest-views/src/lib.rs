//! WASI 0.3 guest exercising `wasdk:views/{windows,screens,views}@0.1.0`
//! (capability denial, `request-view` + `watch-views`, `view.events()` stream, window updates,
//! and live revocation).

wit_bindgen::generate!({
    inline: "
        package waos:guest-views;
        world guest {
            import wasi:cli/stdout@0.3.0;
            import wasdk:views/windows@0.1.0;
            import wasdk:views/screens@0.1.0;
            import wasdk:views/views@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-views/wit/wasdk-views",
    ],
    generate_all,
});

use exports::wasi::cli::run::Guest;
use wasdk::views::screens;
use wasdk::views::views::{self, ViewChange, ViewEvent};
use wasdk::views::windows::{Size, WindowConfig};
use wasi::cli::stdout;

struct GuestViews;

impl Guest for GuestViews {
    async fn run() -> Result<(), ()> {
        let mut changes = views::watch_views();

        let win_cfg = WindowConfig::new();
        win_cfg.set_title("Hello WaOS");
        win_cfg.set_size(Size {
            width: 640.0,
            height: 480.0,
        });

        let req_id = match views::request_view(&win_cfg, Some("guest-views")) {
            Ok(id) => id,
            Err(_) => {
                write_stdout("NO_DISPLAY\n").await;
                return Ok(());
            }
        };

        let screens = screens::screens();
        write_stdout(&format!("SCREENS:{}\n", screens.len())).await;

        let view = loop {
            match changes.next().await {
                Some(ViewChange::Added(v)) if v.request_id() == req_id => break v,
                Some(ViewChange::RequestFailed(f)) if f.request == req_id => {
                    write_stdout(&format!("ERR:{:?}\n", f.error)).await;
                    return Err(());
                }
                Some(_) => {}
                None => {
                    write_stdout("STREAM_ENDED\n").await;
                    return Ok(());
                }
            }
        };

        let metrics = view.metrics();
        write_stdout(&format!(
            "VIEW:{}:{}x{}\n",
            view.id(),
            metrics.width,
            metrics.height
        ))
        .await;

        let window = view.window();
        view.set_cursor("pointer");
        view.request_frame();

        let mut events = view.events().ok_or(())?;
        let mut closed = false;
        while let Some(event) = events.next().await {
            match event {
                ViewEvent::Frame(ts) => {
                    view.present();
                    write_stdout(&format!("FRAME:{ts}\n")).await;
                }
                ViewEvent::Pointer(p) => {
                    if let Some(win) = &window {
                        win.set_title(&format!("Clicked {},{}", p.x as i64, p.y as i64));
                    }
                    write_stdout(&format!(
                        "POINTER:{:?}:{},{}\n",
                        p.phase, p.x as i64, p.y as i64
                    ))
                    .await;
                }
                ViewEvent::CloseRequested => {
                    if let Some(win) = &window {
                        win.close();
                    }
                    closed = true;
                    write_stdout("CLOSED\n").await;
                    break;
                }
                _ => {}
            }
        }

        if !closed {
            write_stdout("STREAM_ENDED\n").await;
        }
        Ok(())
    }
}

async fn write_stdout(text: &str) {
    let (mut tx, rx) = wit_stream::new();
    let done = stdout::write_via_stream(rx);
    let _ = tx.write_all(text.as_bytes().to_vec()).await;
    drop(tx);
    let _ = done.await;
}

export!(GuestViews);
