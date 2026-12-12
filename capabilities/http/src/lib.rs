//! Capability-based HTTP client (`waos-cap-http`).
//!
//! Processes without `/svc/http` receive `HttpError::RequestDenied` on outgoing requests.
//! Processes granted an [`HttpHandle`] can send streaming HTTP/HTTPS requests subject to live
//! revocation via [`RevokeToken`].

mod body;
mod host;
mod simulated;
mod types;

use std::sync::Arc;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};

pub use body::{DEFAULT_BODY_CHANNEL_CAPACITY, HttpBody, HttpBodyParts, HttpBodySender};
pub use host::HostHttp;
pub use simulated::{RecordedRequest, SimulatedHttp};
pub use types::{
    HeaderError, HttpError, HttpFields, HttpMethod, HttpRequest, HttpRequestOptions, HttpResponse,
    HttpScheme, RequestOptionsError, is_valid_authority, is_valid_path_with_query, is_valid_scheme,
    is_valid_status_code, is_valid_token,
};

/// Permission capability identifier for outgoing HTTP/HTTPS requests (`/svc/http`).
pub const CAP_HTTP: &str = "http";

/// Underlying host or simulated HTTP client.
#[async_trait]
pub trait HttpClient: Send + Sync + 'static {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError>;
}

/// Live-revocable capability handle to [`HttpClient`] bound at `/svc/http`.
#[derive(Clone)]
pub struct HttpHandle {
    inner: Arc<dyn HttpClient>,
    token: RevokeToken,
}

impl HttpHandle {
    pub fn new(inner: Arc<dyn HttpClient>, token: RevokeToken) -> Self {
        Self { inner, token }
    }

    pub fn is_revoked(&self) -> bool {
        self.token.is_revoked()
    }

    pub async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        if self.token.is_revoked() {
            return Err(HttpError::RequestDenied);
        }
        tokio::select! {
            biased;
            _ = self.token.wait_revoked() => Err(HttpError::RequestDenied),
            res = self.inner.send(request) => res.map(|resp| resp.with_revoke(self.token.clone())),
        }
    }
}

/// `CapabilityProvider` that grants a revocable [`HttpHandle`] at `/svc/http`.
pub struct HttpProvider {
    client: Arc<dyn HttpClient>,
}

impl HttpProvider {
    pub fn new(client: Arc<dyn HttpClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl CapabilityProvider for HttpProvider {
    fn capability(&self) -> &str {
        CAP_HTTP
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(HttpHandle::new(self.client.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_HTTP), handle)
            .with_revoke(gate))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn fields_enforce_case_insensitivity_immutability_and_forbidden_headers() {
        let mut fields = HttpFields::new();
        fields
            .append("Content-Type".into(), b"text/plain".to_vec())
            .unwrap();
        fields
            .append("content-type".into(), b"charset=utf-8".to_vec())
            .unwrap();
        assert!(fields.has("CONTENT-TYPE"));
        assert_eq!(
            fields.get("content-type"),
            vec![b"text/plain".to_vec(), b"charset=utf-8".to_vec()]
        );

        assert_eq!(
            fields.append("Transfer-Encoding".into(), b"chunked".to_vec()),
            Err(HeaderError::Forbidden)
        );
        assert_eq!(
            fields.append("bad name".into(), b"v".to_vec()),
            Err(HeaderError::InvalidSyntax)
        );
        assert_eq!(
            fields.append("x-test".into(), b"bad\r\nval".to_vec()),
            Err(HeaderError::InvalidSyntax)
        );

        let frozen = fields.into_immutable();
        let mut cloned_frozen = frozen.clone();
        assert_eq!(
            cloned_frozen.append("x-a".into(), b"1".to_vec()),
            Err(HeaderError::Immutable)
        );
        let mut mutable = frozen.clone_mutable();
        mutable
            .set("content-type".into(), vec![b"application/json".to_vec()])
            .unwrap();
        assert_eq!(
            mutable.get_and_delete("CONTENT-TYPE").unwrap(),
            vec![b"application/json".to_vec()]
        );
        assert!(!mutable.has("content-type"));
    }

    #[tokio::test]
    async fn handle_enforces_live_revocation_before_and_during_body_stream() {
        let gate = RevokeGate::new();
        let (tx, body) = HttpBody::channel(4);
        let body_cell = Arc::new(std::sync::Mutex::new(Some(body)));
        let sim = Arc::new(SimulatedHttp::new(move |_| {
            let b = body_cell.lock().unwrap().take().unwrap();
            Ok(HttpResponse::new(
                200,
                HttpFields::from_host_immutable(Vec::new()),
                b,
            ))
        }));
        let handle = HttpHandle::new(sim, gate.token());

        tx.send_chunk(b"first-chunk".to_vec()).await.unwrap();
        let mut resp = handle
            .send(HttpRequest::get("http://example.test/stream").unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.body.next_chunk().await,
            Some(Ok(b"first-chunk".to_vec()))
        );

        gate.revoke();
        assert_eq!(
            resp.body.next_chunk().await,
            Some(Err(HttpError::RequestDenied))
        );
        assert!(matches!(
            handle
                .send(HttpRequest::get("http://example.test/after").unwrap())
                .await,
            Err(HttpError::RequestDenied)
        ));
    }

    #[tokio::test]
    async fn host_http_sends_request_and_does_not_auto_follow_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await.unwrap();
            let reply = "HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 5\r\n\r\nhello";
            sock.write_all(reply.as_bytes()).await.unwrap();
        });

        let client = HostHttp::new();
        let resp = client
            .send(HttpRequest::get(&format!("http://{addr}/start")).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status, 302);
        assert_eq!(resp.headers.get("location"), vec![b"/next".to_vec()]);
        let (body, trailers) = resp.body.collect().await.unwrap();
        assert_eq!(body, b"hello");
        assert!(trailers.is_none());
        server.await.unwrap();
    }
}
