//! `TaskSpawner` for `brush` backed by Wasm Component Model async (`wit_bindgen::spawn`),
//! requiring zero OS threads on `wasm32-wasip3`.

use std::future::Future;

use brush_core::ErrorKind;
use brush_core::extensions::TaskSpawner;
use brush_core::tasks::TaskHandle;
use tokio::sync::oneshot;

#[derive(Clone, Default)]
pub struct WitTaskSpawner;

impl TaskSpawner for WitTaskSpawner {
    fn spawn<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        tokio::task::spawn_local(async move {
            let _ = tx.send(future.await);
        });
        TaskHandle::from_future(async move {
            rx.await
                .map_err(|err| ErrorKind::TaskError(Box::new(err)).into())
        })
    }

    fn spawn_blocking<F>(
        &self,
        future: F,
    ) -> impl Future<Output = TaskHandle<F::Output>> + Send + use<F>
    where
        F: Future + Send + 'static,
        F::Output: Send + Sync + 'static,
    {
        std::future::ready(self.spawn(future))
    }
}
