//! Shared typed `Node<N>` and type-erased `AnyNode` wrappers for Web Audio graph connections.

use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use waos_cap_audio::web_audio_api::node::AudioNode;

pub struct Node<N>(Arc<Mutex<N>>);

impl<N: AudioNode + Send + 'static> Node<N> {
    pub(crate) fn new(node: N) -> Self {
        Self(Arc::new(Mutex::new(node)))
    }

    pub(crate) fn any(&self) -> AnyNode {
        AnyNode(Arc::clone(&self.0) as Arc<dyn Graphed>)
    }

    pub(crate) fn with<T>(&self, call: impl FnOnce(&mut N) -> T) -> T {
        call(&mut lock(&self.0))
    }
}

#[derive(Clone)]
pub struct AnyNode(Arc<dyn Graphed>);

impl AnyNode {
    pub(crate) fn with<T>(&self, call: impl FnOnce(&dyn AudioNode) -> T) -> T {
        call(&*self.0.locked())
    }

    pub(crate) fn with_both<T>(
        &self,
        other: &AnyNode,
        call: impl FnOnce(&dyn AudioNode, &dyn AudioNode) -> T,
    ) -> T {
        let this = self.0.locked();
        if self.is(other) {
            return call(&*this, &*this);
        }
        call(&*this, &*other.0.locked())
    }

    fn is(&self, other: &AnyNode) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(&self.0), Arc::as_ptr(&other.0))
    }
}

trait Graphed: Send + Sync {
    fn locked(&self) -> Box<dyn Deref<Target = dyn AudioNode> + '_>;
}

impl<N: AudioNode + Send + 'static> Graphed for Mutex<N> {
    fn locked(&self) -> Box<dyn Deref<Target = dyn AudioNode> + '_> {
        Box::new(Locked(lock(self)))
    }
}

struct Locked<'a, N>(MutexGuard<'a, N>);

impl<N: AudioNode + 'static> Deref for Locked<'_, N> {
    type Target = dyn AudioNode;

    fn deref(&self) -> &(dyn AudioNode + 'static) {
        &*self.0
    }
}

fn lock<N>(node: &Mutex<N>) -> MutexGuard<'_, N> {
    node.lock().unwrap_or_else(PoisonError::into_inner)
}
