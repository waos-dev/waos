//! `WaftOpener` (`waos_cap_opener::Opener`) dispatching native `waft-embedder` `Opener`
//! operations onto `waft::App` via [`MainThread`].

use std::path::Path;

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft_embedder::OpenError as WaftOpenError;
use waos_cap_opener::{Opener, OpenerError};

use super::main_thread::MainThread;

/// Host `Opener` capability backed by Waft's `Platform::opener`.
pub struct WaftOpener {
    main: MainThread,
}

impl WaftOpener {
    pub fn new(main: MainThread) -> Self {
        Self { main }
    }
}

#[async_trait]
impl Opener for WaftOpener {
    async fn open_link(&self, url: &str) -> Result<(), OpenerError> {
        let url = url.to_owned();
        run_open(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(opener) = platform.opener() else {
                let _ = reply.send(Err(OpenerError::Unsupported));
                return;
            };
            let fut = opener.open_link(&url);
            app.spawn(async move |_cx| {
                let _ = reply.send(fut.await.map_err(from_waft_error));
            });
        })
        .await
    }

    async fn open_file(&self, host_path: &Path) -> Result<(), OpenerError> {
        let path = host_path.to_path_buf();
        run_open(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(opener) = platform.opener() else {
                let _ = reply.send(Err(OpenerError::Unsupported));
                return;
            };
            let fut = opener.open_file(&path);
            app.spawn(async move |_cx| {
                let _ = reply.send(fut.await.map_err(from_waft_error));
            });
        })
        .await
    }

    async fn reveal_file(&self, host_path: &Path) -> Result<(), OpenerError> {
        let path = host_path.to_path_buf();
        run_open(&self.main, move |app, reply| {
            let platform = app.platform();
            let Some(opener) = platform.opener() else {
                let _ = reply.send(Err(OpenerError::Unsupported));
                return;
            };
            let fut = opener.reveal_file(&path);
            app.spawn(async move |_cx| {
                let _ = reply.send(fut.await.map_err(from_waft_error));
            });
        })
        .await
    }

    async fn can_open_link(&self, url: &str) -> Option<bool> {
        let url = url.to_owned();
        let (reply, rx) = oneshot::channel();
        if !self.main.dispatch(move |app| {
            let answer = app.platform().opener().and_then(|o| o.can_open_link(&url));
            let _ = reply.send(answer);
        }) {
            return None;
        }
        rx.await.ok().flatten()
    }
}

async fn run_open(
    main: &MainThread,
    launch: impl FnOnce(&mut waft::App, oneshot::Sender<Result<(), OpenerError>>) + Send + 'static,
) -> Result<(), OpenerError> {
    let (reply, rx) = oneshot::channel();
    if !main.dispatch(move |app| launch(app, reply)) {
        return Err(OpenerError::Failed("desktop host closed".to_owned()));
    }
    rx.await
        .unwrap_or_else(|_| Err(OpenerError::Failed("desktop host closed".to_owned())))
}

fn from_waft_error(err: WaftOpenError) -> OpenerError {
    match err {
        WaftOpenError::NoApp => OpenerError::NoApp,
        WaftOpenError::Failed(msg) => OpenerError::Failed(msg),
    }
}
