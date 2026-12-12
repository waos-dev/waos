//! Streaming HTTP body and trailers channels with live capability revocation.

use tokio::sync::{mpsc, oneshot};
use waos_kernel::RevokeToken;

use crate::types::{HttpError, HttpFields};

/// Default bounded chunk capacity between producers and consumers (provides backpressure).
pub const DEFAULT_BODY_CHANNEL_CAPACITY: usize = 16;

/// Producer half of a streaming [`HttpBody`].
pub struct HttpBodySender {
    chunks: mpsc::Sender<Result<Vec<u8>, HttpError>>,
    trailers: Option<oneshot::Sender<Result<Option<HttpFields>, HttpError>>>,
}

impl HttpBodySender {
    /// Sends the next non-empty chunk, awaiting backpressure if the receiver is full.
    pub async fn send_chunk(&self, chunk: Vec<u8>) -> Result<(), Vec<u8>> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.chunks
            .send(Ok(chunk))
            .await
            .map_err(|e| e.0.unwrap_or_default())
    }

    /// Sends a stream error to the body consumer.
    pub async fn send_error(&self, err: HttpError) {
        let _ = self.chunks.send(Err(err)).await;
    }

    /// Closes the chunk stream and delivers the final trailers (or error).
    pub fn finish(mut self, trailers: Result<Option<HttpFields>, HttpError>) {
        if let Some(tx) = self.trailers.take() {
            let _ = tx.send(trailers);
        }
    }

    /// Returns a clone of the underlying chunk sender for concurrent piping.
    pub fn chunk_sender(&self) -> mpsc::Sender<Result<Vec<u8>, HttpError>> {
        self.chunks.clone()
    }

    /// Takes ownership of the trailers oneshot sender.
    pub fn take_trailers_sender(
        &mut self,
    ) -> Option<oneshot::Sender<Result<Option<HttpFields>, HttpError>>> {
        self.trailers.take()
    }
}

impl Drop for HttpBodySender {
    fn drop(&mut self) {
        if let Some(tx) = self.trailers.take() {
            let _ = tx.send(Ok(None));
        }
    }
}

/// Raw channel receivers and revocation token extracted from an [`HttpBody`].
pub struct HttpBodyParts {
    pub chunks: mpsc::Receiver<Result<Vec<u8>, HttpError>>,
    pub trailers: oneshot::Receiver<Result<Option<HttpFields>, HttpError>>,
    pub revoke: RevokeToken,
}

/// Streaming HTTP body with optional trailers and live revocation cancellation.
pub struct HttpBody {
    chunks: mpsc::Receiver<Result<Vec<u8>, HttpError>>,
    trailers: oneshot::Receiver<Result<Option<HttpFields>, HttpError>>,
    revoke: RevokeToken,
}

impl HttpBody {
    /// Creates an empty body with no trailers.
    pub fn empty() -> Self {
        let (tx, body) = Self::channel(1);
        tx.finish(Ok(None));
        body
    }

    /// Creates a body preloaded with a single byte buffer and no trailers.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let (tx, body) = Self::channel(1);
        if !bytes.is_empty() {
            let _ = tx.chunks.try_send(Ok(bytes));
        }
        tx.finish(Ok(None));
        body
    }

    /// Creates a bounded streaming `(HttpBodySender, HttpBody)` pair.
    pub fn channel(capacity: usize) -> (HttpBodySender, Self) {
        let (chunk_tx, chunk_rx) = mpsc::channel(capacity.max(1));
        let (trailers_tx, trailers_rx) = oneshot::channel();
        (
            HttpBodySender {
                chunks: chunk_tx,
                trailers: Some(trailers_tx),
            },
            Self {
                chunks: chunk_rx,
                trailers: trailers_rx,
                revoke: RevokeToken::never(),
            },
        )
    }

    /// Attaches a live [`RevokeToken`]; revoking it immediately aborts reads and trailers.
    pub(crate) fn with_revoke(mut self, revoke: RevokeToken) -> Self {
        self.revoke = revoke;
        self
    }

    /// Reads the next chunk of bytes, returning `None` at clean EOF or `Some(Err(..))` on
    /// transport error or live revocation.
    pub async fn next_chunk(&mut self) -> Option<Result<Vec<u8>, HttpError>> {
        if self.revoke.is_revoked() {
            return Some(Err(HttpError::RequestDenied));
        }
        tokio::select! {
            biased;
            _ = self.revoke.wait_revoked() => Some(Err(HttpError::RequestDenied)),
            chunk = self.chunks.recv() => chunk,
        }
    }

    /// Consumes the body after chunks finish and awaits the trailing headers result.
    pub async fn finish_trailers(self) -> Result<Option<HttpFields>, HttpError> {
        if self.revoke.is_revoked() {
            return Err(HttpError::RequestDenied);
        }
        tokio::select! {
            biased;
            _ = self.revoke.wait_revoked() => Err(HttpError::RequestDenied),
            res = self.trailers => res.unwrap_or(Ok(None)),
        }
    }

    /// Splits into raw chunk receiver, trailers receiver, and revocation token (for streaming
    /// adapters).
    pub fn into_parts(self) -> HttpBodyParts {
        HttpBodyParts {
            chunks: self.chunks,
            trailers: self.trailers,
            revoke: self.revoke,
        }
    }

    /// Collects the entire body and optional trailers into memory.
    pub async fn collect(mut self) -> Result<(Vec<u8>, Option<HttpFields>), HttpError> {
        let mut buf = Vec::new();
        while let Some(chunk) = self.next_chunk().await {
            buf.extend_from_slice(&chunk?);
        }
        let trailers = self.finish_trailers().await?;
        Ok((buf, trailers))
    }
}
