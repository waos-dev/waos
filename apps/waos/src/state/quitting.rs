//! Quitting while programs run, by WaOS's rule (`WaOSHandle::request_exit`): Waft's host asks the app
//! whether it may quit, as macOS's Quit and Cmd-Q do, or WaOS asks itself, as its own Quit WaOS
//! does on Windows and Linux, in its tray icon's menu and its launcher's "…" ([`ask_to_quit`]),
//! and WaOS asks every program running, each unfrozen by the engine while it owes the answer. Once every one has answered, the app answers
//! the host: exit if every one agreed, having stopped every run, stopped listening, so the
//! socket file is gone, and kept every program's day; cancel if any refused, and nothing closes.
//! Every quit asks again, even while the programs decide an earlier one, and each is decided on
//! its own. A program that never answers keeps WaOS open until it is stopped, which the run's
//! `waos` does when its user presses Ctrl-C; a program that ends while asked has answered
//! exit.
//!
//! The invariant: the server is stopped, then WaOS is shut down, every run stopped and every day
//! kept, before exit is answered, never after, by whichever quit was agreed first, and every
//! quit agreed waits for it. On macOS the answer ends the process without unwinding, so what is
//! still there then stays: a socket file, and programs stopped mid-frame; and WaOS, which the app
//! keeps for its whole life as its singleton, is never dropped, so it is shut down here.

use std::cell::RefCell;
use std::rc::Rc;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;
use waft::ui::{AppExitResponse, AppExitType, TargetPlatform};
use waft::{App, AppLifecycleListener, AsyncApp, Handle, Task};
use waft_services::ServicesBinding;
use waos::{WaOS, WaOSHandle};
use waos_engine::bindings::wasdk::platform::lifecycle::AppExitResponse as ProgramsAnswer;

use crate::logic::dev_server::DevServer;

/// Whether WaOS's own menus offer Quit WaOS, its tray icon's and its launcher's "…": on Windows and
/// Linux, where WaOS has no menu of the system's to quit from; macOS quits from its menu bar.
#[cfg(desktop)]
pub(crate) fn offers_quit(platform: TargetPlatform) -> bool {
    matches!(platform, TargetPlatform::Windows | TargetPlatform::Linux)
}

/// Asks WaOS to quit, as Cmd-Q does: the same quit, which asks every app running first, and quits
/// only once every one agreed.
pub(crate) fn ask_to_quit(app: &mut App) {
    let services = ServicesBinding::instance(app);
    let _answer = services.exit_application(app, AppExitType::Cancelable, 0);
}

/// From now on, a quit asks every app running in `waos`, the app's own, first, and once they agree
/// stops `server` and shuts `waos` down.
pub(crate) fn ask_programs_before_quitting(app: &mut App, waos: Handle<WaOS>, server: DevServer) {
    let handle = app.get(waos).handle();
    let quit = Rc::new(Quit::new(waos, handle, server));
    AppLifecycleListener::new(app)
        .on_exit_requested(app, Rc::new(move |app: &mut App| answer_quit(app, &quit)));
}

/// Asks every app running whether it may end, and answers once every one has: exit, once the
/// server is stopped and WaOS is shut down, if every one agreed; cancel if any refused.
fn answer_quit(app: &mut App, quit: &Rc<Quit>) -> Task<AppExitResponse> {
    tracing::info!("WaOS is asked to quit: asking every program");
    let asking = quit.request_exit();
    let quit = Rc::clone(quit);
    app.spawn(async move |cx| {
        if asking.await == ProgramsAnswer::Cancel {
            tracing::info!("WaOS stays");
            return AppExitResponse::Cancel;
        }
        tracing::info!("WaOS stops what runs and quits");
        quit.end(cx).await;
        AppExitResponse::Exit
    })
}

/// WaOS, the app's own, and the dev server, until the first quit every program agreed to stops
/// the server and shuts WaOS down.
struct Quit {
    /// What asks the apps running, while WaOS runs.
    handle: WaOSHandle,
    waos: Handle<WaOS>,
    server: RefCell<Option<DevServer>>,
    /// Told once the server is stopped and WaOS is shut down.
    done: RefCell<Option<oneshot::Sender<()>>>,
    ended: Shared<oneshot::Receiver<()>>,
}

impl Quit {
    fn new(waos: Handle<WaOS>, handle: WaOSHandle, server: DevServer) -> Quit {
        let (done, ended) = oneshot::channel();
        Quit {
            handle,
            waos,
            server: RefCell::new(Some(server)),
            done: RefCell::new(Some(done)),
            ended: ended.shared(),
        }
    }

    /// Asks every app running whether WaOS may quit: exit once every one agreed.
    fn request_exit(&self) -> impl Future<Output = ProgramsAnswer> + use<> {
        self.handle.request_exit()
    }

    /// Stops the server off the main thread, which removes the socket file and lets go of its
    /// handle of WaOS, then shuts WaOS down, which stops every run, each attach hearing its end,
    /// and keeps every app's day, unless a quit is doing so already; resolves once it is done.
    async fn end(&self, cx: &AsyncApp) {
        let server = self.server.borrow_mut().take();
        if let Some(server) = server {
            cx.run_in_background(move || drop(server)).await;
            let shutting_down = cx.update(|app| app.get(self.waos).shut_down());
            shutting_down.await;
            let done = self.done.borrow_mut().take();
            if let Some(done) = done {
                // The other end is `ended`'s, here as long as this is.
                let _ = done.send(());
            }
        }
        // Sent by whichever quit ended WaOS, once it had.
        let _ = self.ended.clone().await;
    }
}
