//! Scheduled source wrapper (`OscillatorNode`, `AudioBufferSourceNode`, `ConstantSourceNode`)
//! exposing the Web Audio `ended` event as an async future.

use std::future::Future;
use std::sync::Arc;

use tokio::sync::watch;
use waos_cap_audio::web_audio_api::node::AudioScheduledSourceNode;

use crate::mistakes::trapping;
use crate::nodes::{AnyNode, Node};

pub struct Source<N> {
    node: Node<N>,
    ended: Arc<watch::Sender<bool>>,
}

impl<N: AudioScheduledSourceNode + Send + 'static> Source<N> {
    pub(crate) fn new(node: N) -> Self {
        let ended = Arc::new(watch::Sender::new(false));
        let on_end = Arc::clone(&ended);
        node.set_onended(move |_| {
            on_end.send_replace(true);
        });
        Self {
            node: Node::new(node),
            ended,
        }
    }

    pub(crate) fn node(&self) -> &Node<N> {
        &self.node
    }

    pub(crate) fn any(&self) -> AnyNode {
        self.node.any()
    }

    pub(crate) fn start(&self, _when: f64, start: impl FnOnce(&mut N)) -> wasmtime::Result<()> {
        trapping(|| self.node.with(start))
    }

    pub(crate) fn ended(&self) -> impl Future<Output = ()> + Send + 'static + use<N> {
        let mut rx = self.ended.subscribe();
        async move {
            let _ = rx.wait_for(|done| *done).await;
        }
    }
}
