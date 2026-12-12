//! `waft_embedder::Opener` backed by `wasdk::opener`.

use std::path::Path;

use waft_embedder::{OpenError, OpenFuture, Opener};
use wasdk::opener;

#[derive(Default)]
pub(crate) struct WasdkOpener;

impl Opener for WasdkOpener {
    fn open_link(&self, link: &str) -> OpenFuture {
        let url = link.to_owned();
        Box::pin(async move { opener::open_link(url).await.map_err(map_error) })
    }

    fn open_file(&self, path: &Path) -> OpenFuture {
        let path = path.to_string_lossy().into_owned();
        Box::pin(async move { opener::open_file(path).await.map_err(map_error) })
    }

    fn reveal_file(&self, path: &Path) -> OpenFuture {
        let path = path.to_string_lossy().into_owned();
        Box::pin(async move { opener::reveal_file(path).await.map_err(map_error) })
    }

    fn can_open_link(&self, _link: &str) -> Option<bool> {
        None
    }
}

fn map_error(err: opener::OpenerError) -> OpenError {
    match err {
        opener::OpenerError::NoApp => OpenError::NoApp,
        opener::OpenerError::Denied => OpenError::Failed("permission denied".to_owned()),
        opener::OpenerError::Unsupported => OpenError::Failed("unsupported".to_owned()),
        opener::OpenerError::Failed(msg) => OpenError::Failed(msg),
    }
}
