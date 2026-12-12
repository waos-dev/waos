//! One-shot reply channel paired with a keyboard event (`KeyReply` + `KeyInput`).
//!
//! The host claims each key synchronously from the OS and awaits the returned [`KeyHandledFuture`].
//! Once the guest answers `false` (or drops the [`KeyReply`] unanswered), the host can hand the
//! original key back to the platform menu bar (e.g. macOS `Cmd+Q` / `Cmd+H` / `Cmd+M`).

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use tokio::sync::oneshot;

use crate::KeyEvent;

/// Future resolving to whether the guest handled a delivered key event.
pub type KeyHandledFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// One-shot reply paired with a [`KeyEvent`] delivered to a guest view.
///
/// Only the first [`answer`](Self::answer) call takes effect; dropping an unanswered reply
/// resolves as `false` (not handled) so hosts awaiting it never hang and simple programs still
/// let unhandled system shortcuts reach the OS menu bar.
pub struct KeyReply(Mutex<Option<oneshot::Sender<bool>>>);

impl KeyReply {
    /// Creates a `(KeyReply, KeyHandledFuture)` pair awaited by the host.
    pub fn awaited() -> (Self, KeyHandledFuture) {
        let (tx, rx) = oneshot::channel();
        let fut = Box::pin(async move { rx.await.unwrap_or(false) });
        (Self(Mutex::new(Some(tx))), fut)
    }

    /// Creates a reply nobody awaits (for synthesized modifier catch-up keys or unit tests).
    pub fn unheard() -> Self {
        Self(Mutex::new(None))
    }

    /// Reports whether the guest handled the key; subsequent calls are ignored.
    pub fn answer(&self, handled: bool) {
        if let Some(tx) = self.0.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = tx.send(handled);
        }
    }
}

impl Drop for KeyReply {
    fn drop(&mut self) {
        self.answer(false);
    }
}

impl fmt::Debug for KeyReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pending = self.0.lock().unwrap_or_else(|p| p.into_inner()).is_some();
        f.debug_struct("KeyReply")
            .field("pending", &pending)
            .finish()
    }
}

/// A keyboard event paired with its one-shot [`KeyReply`].
#[derive(Debug)]
pub struct KeyInput {
    pub event: KeyEvent,
    pub reply: KeyReply,
}

impl KeyInput {
    pub fn new(event: KeyEvent, reply: KeyReply) -> Self {
        Self { event, reply }
    }

    pub fn unheard(event: KeyEvent) -> Self {
        Self {
            event,
            reply: KeyReply::unheard(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_answer_wins() {
        let (reply, handled) = KeyReply::awaited();
        reply.answer(true);
        reply.answer(false);
        assert!(handled.await);
    }

    #[tokio::test]
    async fn dropped_unanswered_resolves_as_unhandled() {
        let (reply, handled) = KeyReply::awaited();
        drop(reply);
        assert!(!handled.await);
    }
}
