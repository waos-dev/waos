//! HTTP request, response, header, option, and error domain types.

use std::fmt;
use std::time::Duration;

use crate::body::HttpBody;

/// Maximum aggregate size (in bytes) of a single `HttpFields` collection (256 KiB).
const MAX_FIELDS_TOTAL_BYTES: usize = 256 * 1024;
/// Maximum size (in bytes) of a single header value (64 KiB).
const MAX_FIELD_VALUE_BYTES: usize = 64 * 1024;

/// Hop-by-hop headers forbidden from guest mutation on outgoing HTTP requests.
const FORBIDDEN_HEADER_NAMES: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Standard HTTP request method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Head,
    Post,
    Put,
    Delete,
    Connect,
    Options,
    Trace,
    Patch,
    Other(String),
}

impl HttpMethod {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Connect => "CONNECT",
            Self::Options => "OPTIONS",
            Self::Trace => "TRACE",
            Self::Patch => "PATCH",
            Self::Other(s) => s.as_str(),
        }
    }

    pub fn validate(&self) -> bool {
        match self {
            Self::Other(s) => is_valid_token(s),
            _ => true,
        }
    }
}

/// HTTP URI scheme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpScheme {
    Http,
    Https,
    Other(String),
}

impl HttpScheme {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Other(s) => s.as_str(),
        }
    }

    pub fn validate(&self) -> bool {
        match self {
            Self::Http | Self::Https => true,
            Self::Other(s) => is_valid_scheme(s),
        }
    }
}

/// Errors returned when validating or mutating [`HttpFields`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderError {
    InvalidSyntax,
    Forbidden,
    Immutable,
    SizeExceeded,
    Other(Option<String>),
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSyntax => write!(f, "invalid header syntax"),
            Self::Forbidden => write!(f, "forbidden header name"),
            Self::Immutable => write!(f, "headers are immutable"),
            Self::SizeExceeded => write!(f, "header size limit exceeded"),
            Self::Other(Some(msg)) => write!(f, "{msg}"),
            Self::Other(None) => write!(f, "header error"),
        }
    }
}

impl std::error::Error for HeaderError {}

/// Errors returned when mutating [`HttpRequestOptions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestOptionsError {
    NotSupported,
    Immutable,
    Other(Option<String>),
}

/// Case-insensitive HTTP header/trailer map preserving original casing and insertion order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpFields {
    entries: Vec<(String, Vec<u8>)>,
    immutable: bool,
}

impl HttpFields {
    pub fn new() -> Self {
        Self::default()
    }

    /// Constructs mutable fields, validating syntax, forbidden header names, and size limits.
    pub fn from_list(entries: Vec<(String, Vec<u8>)>) -> Result<Self, HeaderError> {
        let mut fields = Self::new();
        for (name, value) in entries {
            fields.append(name, value)?;
        }
        Ok(fields)
    }

    /// Constructs immutable host-supplied fields (e.g. HTTP response headers) without rejecting
    /// server-sent hop-by-hop headers.
    pub fn from_host_immutable(entries: Vec<(String, Vec<u8>)>) -> Self {
        Self {
            entries,
            immutable: true,
        }
    }

    pub fn into_immutable(mut self) -> Self {
        self.immutable = true;
        self
    }

    pub fn is_immutable(&self) -> bool {
        self.immutable
    }

    pub fn get(&self, name: &str) -> Vec<Vec<u8>> {
        if !is_valid_token(name) {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .collect()
    }

    pub fn has(&self, name: &str) -> bool {
        if !is_valid_token(name) {
            return false;
        }
        self.entries
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    pub fn set(&mut self, name: String, values: Vec<Vec<u8>>) -> Result<(), HeaderError> {
        self.ensure_mutable()?;
        validate_header_name(&name)?;
        for v in &values {
            validate_header_value(v)?;
        }
        let retained_bytes: usize = self
            .entries
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case(&name))
            .map(|(k, v)| k.len() + v.len())
            .sum();
        let added_bytes: usize = values.iter().map(|v| name.len() + v.len()).sum();
        if retained_bytes + added_bytes > MAX_FIELDS_TOTAL_BYTES {
            return Err(HeaderError::SizeExceeded);
        }
        self.entries.retain(|(k, _)| !k.eq_ignore_ascii_case(&name));
        for v in values {
            self.entries.push((name.clone(), v));
        }
        Ok(())
    }

    pub fn delete(&mut self, name: &str) -> Result<(), HeaderError> {
        self.ensure_mutable()?;
        validate_header_name(name)?;
        self.entries.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        Ok(())
    }

    pub fn get_and_delete(&mut self, name: &str) -> Result<Vec<Vec<u8>>, HeaderError> {
        self.ensure_mutable()?;
        validate_header_name(name)?;
        let mut removed = Vec::new();
        self.entries.retain(|(k, v)| {
            if k.eq_ignore_ascii_case(name) {
                removed.push(v.clone());
                false
            } else {
                true
            }
        });
        Ok(removed)
    }

    pub fn append(&mut self, name: String, value: Vec<u8>) -> Result<(), HeaderError> {
        self.ensure_mutable()?;
        validate_header_name(&name)?;
        validate_header_value(&value)?;
        let current_bytes: usize = self.entries.iter().map(|(k, v)| k.len() + v.len()).sum();
        if current_bytes + name.len() + value.len() > MAX_FIELDS_TOTAL_BYTES {
            return Err(HeaderError::SizeExceeded);
        }
        self.entries.push((name, value));
        Ok(())
    }

    pub fn entries(&self) -> &[(String, Vec<u8>)] {
        &self.entries
    }

    pub fn clone_mutable(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            immutable: false,
        }
    }

    fn ensure_mutable(&self) -> Result<(), HeaderError> {
        if self.immutable {
            Err(HeaderError::Immutable)
        } else {
            Ok(())
        }
    }
}

/// Per-request transport timeout options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpRequestOptions {
    pub connect_timeout: Option<Duration>,
    pub first_byte_timeout: Option<Duration>,
    pub between_bytes_timeout: Option<Duration>,
}

/// Outgoing HTTP request submitted to an [`HttpClient`](crate::HttpClient).
pub struct HttpRequest {
    pub method: HttpMethod,
    pub scheme: Option<HttpScheme>,
    pub authority: Option<String>,
    pub path_with_query: Option<String>,
    pub headers: HttpFields,
    pub options: HttpRequestOptions,
    pub body: HttpBody,
}

impl HttpRequest {
    pub fn get(url: &str) -> Result<Self, HttpError> {
        let parsed = reqwest::Url::parse(url).map_err(|_| HttpError::RequestUriInvalid)?;
        let scheme = match parsed.scheme() {
            "http" => HttpScheme::Http,
            "https" => HttpScheme::Https,
            other => HttpScheme::Other(other.to_owned()),
        };
        let host = parsed.host_str().ok_or(HttpError::RequestUriInvalid)?;
        let authority = match parsed.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let path_with_query = match parsed.query() {
            Some(q) => format!("{}?{q}", parsed.path()),
            None => parsed.path().to_owned(),
        };
        Ok(Self {
            method: HttpMethod::Get,
            scheme: Some(scheme),
            authority: Some(authority),
            path_with_query: Some(path_with_query),
            headers: HttpFields::new(),
            options: HttpRequestOptions::default(),
            body: HttpBody::empty(),
        })
    }

    /// Assembles and validates the target URL string from `scheme`, `authority`, and
    /// `path_with_query`.
    pub fn target_url(&self) -> Result<String, HttpError> {
        let scheme = match self.scheme.as_ref().unwrap_or(&HttpScheme::Https) {
            HttpScheme::Http => "http",
            HttpScheme::Https => "https",
            HttpScheme::Other(_) => return Err(HttpError::RequestUriInvalid),
        };
        let authority = self
            .authority
            .as_deref()
            .filter(|a| !a.is_empty())
            .ok_or(HttpError::RequestUriInvalid)?;
        let raw_path = self.path_with_query.as_deref().unwrap_or("/");
        let path = if raw_path.is_empty() {
            "/"
        } else if raw_path.starts_with('/') || raw_path.starts_with('?') {
            raw_path
        } else {
            return Err(HttpError::RequestUriInvalid);
        };
        let full = if path.starts_with('?') {
            format!("{scheme}://{authority}/{path}")
        } else {
            format!("{scheme}://{authority}{path}")
        };
        reqwest::Url::parse(&full).map_err(|_| HttpError::RequestUriInvalid)?;
        Ok(full)
    }
}

/// Incoming HTTP response returned by an [`HttpClient`](crate::HttpClient).
pub struct HttpResponse {
    pub status: u16,
    pub headers: HttpFields,
    pub body: HttpBody,
}

impl HttpResponse {
    pub fn new(status: u16, headers: HttpFields, body: HttpBody) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    pub fn ok_bytes(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: HttpFields::from_host_immutable(Vec::new()),
            body: HttpBody::from_bytes(body.into()),
        }
    }

    pub(crate) fn with_revoke(mut self, revoke: waos_kernel::RevokeToken) -> Self {
        self.body = self.body.with_revoke(revoke);
        self
    }
}

/// Transport and protocol errors aligned with `wasi:http/types.error-code`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpError {
    DnsTimeout,
    DnsError {
        rcode: Option<String>,
        info_code: Option<u16>,
    },
    DestinationNotFound,
    DestinationUnavailable,
    DestinationIpProhibited,
    DestinationIpUnroutable,
    ConnectionRefused,
    ConnectionTerminated,
    ConnectionTimeout,
    ConnectionReadTimeout,
    ConnectionWriteTimeout,
    ConnectionLimitReached,
    TlsProtocolError,
    TlsCertificateError,
    TlsAlertReceived {
        alert_id: Option<u8>,
        alert_message: Option<String>,
    },
    RequestDenied,
    RequestLengthRequired,
    RequestBodySize(Option<u64>),
    RequestMethodInvalid,
    RequestUriInvalid,
    RequestUriTooLong,
    RequestHeaderSectionSize(Option<u32>),
    RequestHeaderSize {
        field_name: Option<String>,
        field_size: Option<u32>,
    },
    RequestTrailerSectionSize(Option<u32>),
    RequestTrailerSize {
        field_name: Option<String>,
        field_size: Option<u32>,
    },
    ResponseIncomplete,
    ResponseHeaderSectionSize(Option<u32>),
    ResponseHeaderSize {
        field_name: Option<String>,
        field_size: Option<u32>,
    },
    ResponseBodySize(Option<u64>),
    ResponseTrailerSectionSize(Option<u32>),
    ResponseTrailerSize {
        field_name: Option<String>,
        field_size: Option<u32>,
    },
    ResponseTransferCoding(Option<String>),
    ResponseContentCoding(Option<String>),
    ResponseTimeout,
    UpgradeFailed,
    ProtocolError,
    LoopDetected,
    ConfigurationError,
    InternalError(Option<String>),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequestDenied => write!(f, "HTTP request denied"),
            Self::RequestUriInvalid => write!(f, "invalid HTTP request URI"),
            Self::RequestMethodInvalid => write!(f, "invalid HTTP request method"),
            Self::ConnectionTimeout => write!(f, "HTTP connection timeout"),
            Self::ConnectionReadTimeout => write!(f, "HTTP connection read timeout"),
            Self::ResponseTimeout => write!(f, "HTTP response timeout"),
            Self::ConnectionRefused => write!(f, "HTTP connection refused"),
            Self::TlsCertificateError => write!(f, "TLS certificate error"),
            Self::TlsProtocolError => write!(f, "TLS protocol error"),
            Self::InternalError(Some(msg)) => write!(f, "HTTP internal error: {msg}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// Validates an RFC 9110 HTTP token (used for method names and header field names).
pub fn is_valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            matches!(
                b,
                b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                    | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z'
            )
        })
}

/// Validates an RFC 3986 URI scheme (`ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`).
pub fn is_valid_scheme(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Validates a URI authority (`host[:port]` without whitespace or control characters).
pub fn is_valid_authority(s: &str) -> bool {
    !s.is_empty()
        && !s
            .bytes()
            .any(|b| b <= 0x20 || b >= 0x7f || matches!(b, b'/' | b'?' | b'#' | b'\\'))
}

/// Validates a URI path-with-query (`*` or leading `/` without whitespace or control chars).
pub fn is_valid_path_with_query(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if s == "*" {
        return true;
    }
    (s.starts_with('/') || s.starts_with('?'))
        && !s.bytes().any(|b| b <= 0x20 || b >= 0x7f || b == b'#')
}

/// Validates an HTTP status code (`100..=599`).
pub fn is_valid_status_code(code: u16) -> bool {
    (100..=599).contains(&code)
}

fn validate_header_name(name: &str) -> Result<(), HeaderError> {
    if !is_valid_token(name) {
        return Err(HeaderError::InvalidSyntax);
    }
    if FORBIDDEN_HEADER_NAMES
        .iter()
        .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
    {
        return Err(HeaderError::Forbidden);
    }
    Ok(())
}

fn validate_header_value(value: &[u8]) -> Result<(), HeaderError> {
    if value.len() > MAX_FIELD_VALUE_BYTES {
        return Err(HeaderError::SizeExceeded);
    }
    // RFC 9110 field-vchar / SP / HTAB (reject NUL, CR, LF, and other CTLs).
    if value.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(HeaderError::InvalidSyntax);
    }
    Ok(())
}
