//! WASI 0.3 guest exercising `waos:views/display@0.1.0` (capability check, view/window lifecycle,
//! frame pacing, pointer input, and close).

wit_bindgen::generate!({
    inline: "
        package waos:guest-views;
        world guest {
            import wasi:cli/stdout@0.3.0;
            import waos:views/display@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/waos-views/wit/waos-views",
    ],
    generate_all,
});

use exports::wasi::cli::run::Guest;
use waos::views::display::{self, Size, ViewConfig, ViewEvent, WindowConfig};
use wasi::cli::stdout;

struct GuestViews;

impl Guest for GuestViews {
    async fn run() -> Result<(), ()> {
        let screens = match display::screens() {
            Ok(s) => s,
            Err(_) => {
                write_stdout("NO_DISPLAY\n").await;
                return Ok(());
            }
        };
        write_stdout(&format!("SCREENS:{}\n", screens.len())).await;

        let win_cfg = WindowConfig::new();
        win_cfg.set_title("Hello WaOS");
        win_cfg.set_size(Size {
            width: 640.0,
            height: 480.0,
        });

        let view_cfg = ViewConfig::new();
        view_cfg.set_window(win_cfg);
        view_cfg.set_initial_data("guest-views");

        let view = match display::request_view(view_cfg).await {
            Ok(v) => v,
            Err(err) => {
                write_stdout(&format!("ERR:{err}\n")).await;
                return Err(());
            }
        };

        let metrics = view.metrics().map_err(|_| ())?;
        write_stdout(&format!(
            "VIEW:{}:{}x{}\n",
            view.id(),
            metrics.width,
            metrics.height
        ))
        .await;

        let window = view.window().map_err(|_| ())?;
        view.set_cursor("pointer").map_err(|_| ())?;
        view.request_frame().map_err(|_| ())?;

        loop {
            match view.next_event().await {
                Ok(Some(ViewEvent::Frame(ts))) => {
                    let _ = view.present();
                    write_stdout(&format!("FRAME:{ts}\n")).await;
                }
                Ok(Some(ViewEvent::Pointer(p))) => {
                    if let Some(win) = &window {
                        let _ = win.set_title(&format!("Clicked {},{}", p.x as i64, p.y as i64));
                    }
                    write_stdout(&format!("POINTER:{}:{},{}\n", p.phase, p.x as i64, p.y as i64))
                        .await;
                }
                Ok(Some(ViewEvent::CloseRequested)) => {
                    if let Some(win) = &window {
                        let _ = win.close();
                    }
                    write_stdout("CLOSED\n").await;
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(err) => {
                    write_stdout(&format!("ERR:{err}\n")).await;
                    break;
                }
            }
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
