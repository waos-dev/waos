//! Deterministic in-memory [`HttpClient`] for headless unit and E2E tests.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::HttpClient;
use crate::types::{HttpError, HttpFields, HttpMethod, HttpRequest, HttpResponse};

/// Snapshot of a request received by [`SimulatedHttp`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
    pub trailers: Option<HttpFields>,
}

type HandlerFn = dyn Fn(RecordedRequest) -> Result<HttpResponse, HttpError> + Send + Sync;

/// In-memory programmable HTTP client with request recording.
pub struct SimulatedHttp {
    handler: Arc<HandlerFn>,
    recorded: Mutex<Vec<RecordedRequest>>,
}

impl SimulatedHttp {
    /// Creates a simulated client handled by `handler`.
    pub fn new(
        handler: impl Fn(RecordedRequest) -> Result<HttpResponse, HttpError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            handler: Arc::new(handler),
            recorded: Mutex::new(Vec::new()),
        }
    }

    /// Creates a simulated client that echoes request method, URL, and body back with status 200.
    pub fn echo() -> Self {
        Self::new(|req| {
            let mut headers = HttpFields::new();
            let _ = headers.append("x-echo-method".to_owned(), req.method.as_str().into());
            let _ = headers.append("x-echo-url".to_owned(), req.url.as_bytes().to_vec());
            Ok(HttpResponse::new(
                200,
                headers.into_immutable(),
                crate::HttpBody::from_bytes(req.body),
            ))
        })
    }

    /// Returns all requests observed so far.
    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.recorded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

#[async_trait]
impl HttpClient for SimulatedHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let url = request.target_url()?;
        let method = request.method;
        let headers = request.headers.entries().to_vec();
        let (body, trailers) = request.body.collect().await?;
        let recorded = RecordedRequest {
            method,
            url,
            headers,
            body,
            trailers,
        };
        self.recorded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(recorded.clone());
        (self.handler)(recorded)
    }
}
