//! Host HTTP client implementation (`HostHttp`) backed by `reqwest` + `rustls`.

use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;

use crate::HttpClient;
use crate::body::{DEFAULT_BODY_CHANNEL_CAPACITY, HttpBody};
use crate::types::{HttpError, HttpFields, HttpRequest, HttpResponse};

/// Default connect / first-byte / between-bytes timeout matching `wasmtime-wasi-http`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

/// Host HTTP/HTTPS client using `rustls` + `webpki-roots`.
///
/// Follows `wasi:http` semantics:
/// - Does not automatically follow HTTP redirects (returned to guest as 3xx responses).
/// - Does not transparently decompress `Content-Encoding` (raw bytes preserved).
/// - Streams request and response bodies with bounded backpressure.
/// - Enforces `connect_timeout`, `first_byte_timeout`, and `between_bytes_timeout`.
pub struct HostHttp {
    default_client: reqwest::Client,
}

impl HostHttp {
    pub fn new() -> Self {
        let default_client = build_client(DEFAULT_TIMEOUT)
            .expect("failed to initialize default reqwest HTTP client");
        Self { default_client }
    }

    fn client_for(&self, connect_timeout: Option<Duration>) -> Result<reqwest::Client, HttpError> {
        match connect_timeout {
            None => Ok(self.default_client.clone()),
            Some(timeout) => build_client(timeout),
        }
    }
}

impl Default for HostHttp {
    fn default() -> Self {
        Self::new()
    }
}

fn build_client(connect_timeout: Duration) -> Result<reqwest::Client, HttpError> {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(connect_timeout)
        .build()
        .map_err(|e| HttpError::InternalError(Some(e.to_string())))
}

#[async_trait]
impl HttpClient for HostHttp {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let url = request.target_url()?;
        let method = reqwest::Method::from_bytes(request.method.as_str().as_bytes())
            .map_err(|_| HttpError::RequestMethodInvalid)?;
        let mut headers = HeaderMap::new();
        for (name, value) in request.headers.entries() {
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| HttpError::InternalError(Some(format!("invalid header `{name}`"))))?;
            let header_value = HeaderValue::from_bytes(value).map_err(|_| {
                HttpError::InternalError(Some(format!("invalid header value for `{name}`")))
            })?;
            headers.append(header_name, header_value);
        }

        let client = self.client_for(request.options.connect_timeout)?;
        let first_byte_timeout = request
            .options
            .first_byte_timeout
            .unwrap_or(DEFAULT_TIMEOUT);
        let between_bytes_timeout = request
            .options
            .between_bytes_timeout
            .unwrap_or(DEFAULT_TIMEOUT);

        let body_stream = futures::stream::unfold(request.body, |mut body| async move {
            match body.next_chunk().await {
                Some(Ok(bytes)) => Some((Ok::<Vec<u8>, std::io::Error>(bytes), body)),
                Some(Err(err)) => Some((Err(std::io::Error::other(err.to_string())), body)),
                None => None,
            }
        });

        let req_builder = client
            .request(method, &url)
            .headers(headers)
            .body(reqwest::Body::wrap_stream(body_stream));

        let resp = tokio::time::timeout(first_byte_timeout, req_builder.send())
            .await
            .map_err(|_| HttpError::ResponseTimeout)?
            .map_err(map_reqwest_error)?;

        let status = resp.status().as_u16();
        let resp_headers: Vec<(String, Vec<u8>)> = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.as_bytes().to_vec()))
            .collect();
        let headers = HttpFields::from_host_immutable(resp_headers);

        let (sender, body) = HttpBody::channel(DEFAULT_BODY_CHANNEL_CAPACITY);
        tokio::spawn(pump_response_body(resp, sender, between_bytes_timeout));

        Ok(HttpResponse::new(status, headers, body))
    }
}

async fn pump_response_body(
    resp: reqwest::Response,
    sender: crate::body::HttpBodySender,
    between_bytes_timeout: Duration,
) {
    let mut stream = resp.bytes_stream();
    loop {
        match tokio::time::timeout(between_bytes_timeout, stream.next()).await {
            Err(_) => {
                sender.send_error(HttpError::ConnectionReadTimeout).await;
                sender.finish(Err(HttpError::ConnectionReadTimeout));
                return;
            }
            Ok(None) => {
                sender.finish(Ok(None));
                return;
            }
            Ok(Some(Ok(bytes))) => {
                if !bytes.is_empty() && sender.send_chunk(bytes.to_vec()).await.is_err() {
                    return;
                }
            }
            Ok(Some(Err(err))) => {
                let mapped = map_reqwest_error(err);
                sender.send_error(mapped.clone()).await;
                sender.finish(Err(mapped));
                return;
            }
        }
    }
}

fn map_reqwest_error(err: reqwest::Error) -> HttpError {
    if err.is_timeout() {
        if err.is_connect() {
            return HttpError::ConnectionTimeout;
        }
        return HttpError::ResponseTimeout;
    }
    if err.is_connect() {
        let lower = err.to_string().to_ascii_lowercase();
        if lower.contains("dns") || lower.contains("failed to lookup") {
            return HttpError::DnsError {
                rcode: None,
                info_code: None,
            };
        }
        if lower.contains("certificate") || lower.contains("invalid peer certificate") {
            return HttpError::TlsCertificateError;
        }
        if lower.contains("tls") || lower.contains("handshake") {
            return HttpError::TlsProtocolError;
        }
        if lower.contains("refused") {
            return HttpError::ConnectionRefused;
        }
        return HttpError::DestinationUnavailable;
    }
    if err.is_body() {
        return HttpError::ResponseIncomplete;
    }
    if err.is_builder() {
        return HttpError::RequestUriInvalid;
    }
    HttpError::InternalError(Some(err.to_string()))
}
