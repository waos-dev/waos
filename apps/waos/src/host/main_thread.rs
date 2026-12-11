//! Lightweight main-thread dispatcher for `Send + Sync` WaOS capability adapters targeting
//! single-threaded (`!Send`) `waft::App`.

use tokio::sync::mpsc;
use waft::App;

type MainJob = Box<dyn FnOnce(&mut App) + Send>;

/// Handle for posting one-shot closures onto `waft::App`'s main UI thread.
#[derive(Clone)]
pub struct MainThread {
    tx: mpsc::UnboundedSender<MainJob>,
}

impl MainThread {
    /// Spawns the main-thread job loop inside `app` and returns its thread-safe sender.
    pub fn start(app: &mut App) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<MainJob>();
        app.spawn(async move |cx| {
            while let Some(job) = rx.recv().await {
                cx.update(|app| job(app));
            }
        });
        Self { tx }
    }

    /// Enqueues `job` to run on `waft::App`'s main thread; returns `false` if the host exited.
    pub fn dispatch(&self, job: impl FnOnce(&mut App) + Send + 'static) -> bool {
        self.tx.send(Box::new(job)).is_ok()
    }

    /// Requests the Waft application to quit with `code`.
    pub fn quit(&self, code: i32) {
        let _ = self.dispatch(move |app| {
            if let Some(exit) = app.platform().app_exit() {
                exit.quit(code);
            } else {
                std::process::exit(code);
            }
        });
    }
}
