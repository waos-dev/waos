//! Quitting while programs run, by the rule of `logic::quit_question`: Waft's host asks the app
//! whether it may quit, and the app asks every program running through `request_exit`, each
//! unfrozen by the engine while it owes the answer. Once every one has answered, the app answers
//! the host: exit if every one agreed, having stopped every run, stopped listening, so the
//! socket file is gone, and kept every program's day; cancel if any refused, and nothing closes.
//! Every quit asks again, even while the programs decide an earlier one, and each is decided on
//! its own. A program that never answers keeps WaOS open until it is stopped, which the run's
//! `waos` does when its user presses Ctrl-C; a program that ends while asked has answered
//! exit.
//!
//! The invariant: WaOS is shut down, every run stopped and every day kept, and the server
//! stopped, before exit is answered, never after, by whichever quit was agreed first, and every
//! quit agreed waits for it. On macOS the answer ends the process without unwinding, so what is
//! still there then stays: a socket file, and programs stopped mid-frame; and WaOS is never
//! dropped, so it is shut down here.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;
use waft::ui::AppExitResponse;
use waft::{App, AppLifecycleListener, AsyncApp, Handle, Task};
use waos::WaOS;
use waos_engine::AppInstance;

use crate::logic::dev_server::DevServer;
use crate::logic::quit_question::every_program_agrees;

/// From now on, a quit asks every app running in `waos` first, and once they agree shuts it down
/// and stops `server`.
pub(crate) fn ask_programs_before_quitting(app: &mut App, waos: Handle<WaOS>, server: DevServer) {
    let stop = Rc::new(ServerStop::new(server));
    AppLifecycleListener::new(app).on_exit_requested(
        app,
        Rc::new(move |app: &mut App| answer_quit(app, waos, &stop)),
    );
}

/// Asks every app running in `waos` whether it may end, and answers once every one has: exit,
/// once WaOS is shut down and the server stopped, if every one agreed; cancel if any refused.
fn answer_quit(app: &mut App, waos: Handle<WaOS>, stop: &Rc<ServerStop>) -> Task<AppExitResponse> {
    tracing::info!("WaOS is asked to quit: asking every program");
    let waos = app.get(waos);
    let (programs, shutting_down) = (waos.app_instances().instances(), waos.shut_down());
    let stop = Rc::clone(stop);
    app.spawn(async move |cx| {
        let asked = programs.iter().map(AppInstance::request_exit);
        if !every_program_agrees(asked).await {
            tracing::info!("a program refused: WaOS stays");
            return AppExitResponse::Cancel;
        }
        tracing::info!(
            programs = programs.len(),
            "every program agreed: WaOS stops what runs and quits"
        );
        stop.stop(cx, shutting_down).await;
        AppExitResponse::Exit
    })
}

/// The dev server, until the first quit every program agreed to shuts WaOS down and stops it.
struct ServerStop {
    server: RefCell<Option<DevServer>>,
    /// Told once WaOS is shut down and the server stopped.
    done: RefCell<Option<oneshot::Sender<()>>>,
    stopped: Shared<oneshot::Receiver<()>>,
}

impl ServerStop {
    fn new(server: DevServer) -> ServerStop {
        let (done, stopped) = oneshot::channel();
        ServerStop {
            server: RefCell::new(Some(server)),
            done: RefCell::new(Some(done)),
            stopped: stopped.shared(),
        }
    }

    /// Awaits `shutting_down`, WaOS's shut-down, which stops every run, each attach hearing its
    /// end, and keeps every app's day, then stops the server off the main thread, which removes
    /// the socket file, unless a quit is doing so already; resolves once it is done.
    async fn stop(&self, cx: &AsyncApp, shutting_down: impl Future<Output = ()>) {
        let server = self.server.borrow_mut().take();
        if let Some(server) = server {
            shutting_down.await;
            cx.run_in_background(move || drop(server)).await;
            let done = self.done.borrow_mut().take();
            if let Some(done) = done {
                // The other end is `stopped`'s, here as long as this is.
                let _ = done.send(());
            }
        }
        // Sent by whichever quit stopped the server, once it had.
        let _ = self.stopped.clone().await;
    }
}
