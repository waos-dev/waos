//! Conversions between `waos-cap-http` domain types and `wasi:http/types@0.3.0` WIT types.

use std::time::Duration;

use waos_cap_http::{HeaderError, HttpError, HttpMethod, HttpScheme, RequestOptionsError};

use crate::bindings::wasi::http::types::{
    self, DnsErrorPayload, ErrorCode, FieldSizePayload, Method, Scheme, TlsAlertReceivedPayload,
};

pub(crate) fn from_wit_method(method: Method) -> HttpMethod {
    match method {
        Method::Get => HttpMethod::Get,
        Method::Head => HttpMethod::Head,
        Method::Post => HttpMethod::Post,
        Method::Put => HttpMethod::Put,
        Method::Delete => HttpMethod::Delete,
        Method::Connect => HttpMethod::Connect,
        Method::Options => HttpMethod::Options,
        Method::Trace => HttpMethod::Trace,
        Method::Patch => HttpMethod::Patch,
        Method::Other(s) => HttpMethod::Other(s),
    }
}

pub(crate) fn to_wit_method(method: &HttpMethod) -> Method {
    match method {
        HttpMethod::Get => Method::Get,
        HttpMethod::Head => Method::Head,
        HttpMethod::Post => Method::Post,
        HttpMethod::Put => Method::Put,
        HttpMethod::Delete => Method::Delete,
        HttpMethod::Connect => Method::Connect,
        HttpMethod::Options => Method::Options,
        HttpMethod::Trace => Method::Trace,
        HttpMethod::Patch => Method::Patch,
        HttpMethod::Other(s) => Method::Other(s.clone()),
    }
}

pub(crate) fn from_wit_scheme(scheme: Scheme) -> HttpScheme {
    match scheme {
        Scheme::Http => HttpScheme::Http,
        Scheme::Https => HttpScheme::Https,
        Scheme::Other(s) => HttpScheme::Other(s),
    }
}

pub(crate) fn to_wit_scheme(scheme: &HttpScheme) -> Scheme {
    match scheme {
        HttpScheme::Http => Scheme::Http,
        HttpScheme::Https => Scheme::Https,
        HttpScheme::Other(s) => Scheme::Other(s.clone()),
    }
}

pub(crate) fn to_wit_header_error(err: HeaderError) -> types::HeaderError {
    match err {
        HeaderError::InvalidSyntax => types::HeaderError::InvalidSyntax,
        HeaderError::Forbidden => types::HeaderError::Forbidden,
        HeaderError::Immutable => types::HeaderError::Immutable,
        HeaderError::SizeExceeded => types::HeaderError::SizeExceeded,
        HeaderError::Other(msg) => types::HeaderError::Other(msg),
    }
}

pub(crate) fn to_wit_options_error(err: RequestOptionsError) -> types::RequestOptionsError {
    match err {
        RequestOptionsError::NotSupported => types::RequestOptionsError::NotSupported,
        RequestOptionsError::Immutable => types::RequestOptionsError::Immutable,
        RequestOptionsError::Other(msg) => types::RequestOptionsError::Other(msg),
    }
}

pub(crate) fn duration_to_nanos(d: Duration) -> u64 {
    d.as_nanos().min(u64::MAX as u128) as u64
}

pub(crate) fn nanos_to_duration(ns: u64) -> Duration {
    Duration::from_nanos(ns)
}

pub(crate) fn to_wit_error_code(err: HttpError) -> ErrorCode {
    match err {
        HttpError::DnsTimeout => ErrorCode::DnsTimeout,
        HttpError::DnsError { rcode, info_code } => {
            ErrorCode::DnsError(DnsErrorPayload { rcode, info_code })
        }
        HttpError::DestinationNotFound => ErrorCode::DestinationNotFound,
        HttpError::DestinationUnavailable => ErrorCode::DestinationUnavailable,
        HttpError::DestinationIpProhibited => ErrorCode::DestinationIpProhibited,
        HttpError::DestinationIpUnroutable => ErrorCode::DestinationIpUnroutable,
        HttpError::ConnectionRefused => ErrorCode::ConnectionRefused,
        HttpError::ConnectionTerminated => ErrorCode::ConnectionTerminated,
        HttpError::ConnectionTimeout => ErrorCode::ConnectionTimeout,
        HttpError::ConnectionReadTimeout => ErrorCode::ConnectionReadTimeout,
        HttpError::ConnectionWriteTimeout => ErrorCode::ConnectionWriteTimeout,
        HttpError::ConnectionLimitReached => ErrorCode::ConnectionLimitReached,
        HttpError::TlsProtocolError => ErrorCode::TlsProtocolError,
        HttpError::TlsCertificateError => ErrorCode::TlsCertificateError,
        HttpError::TlsAlertReceived {
            alert_id,
            alert_message,
        } => ErrorCode::TlsAlertReceived(TlsAlertReceivedPayload {
            alert_id,
            alert_message,
        }),
        HttpError::RequestDenied => ErrorCode::HttpRequestDenied,
        HttpError::RequestLengthRequired => ErrorCode::HttpRequestLengthRequired,
        HttpError::RequestBodySize(n) => ErrorCode::HttpRequestBodySize(n),
        HttpError::RequestMethodInvalid => ErrorCode::HttpRequestMethodInvalid,
        HttpError::RequestUriInvalid => ErrorCode::HttpRequestUriInvalid,
        HttpError::RequestUriTooLong => ErrorCode::HttpRequestUriTooLong,
        HttpError::RequestHeaderSectionSize(n) => ErrorCode::HttpRequestHeaderSectionSize(n),
        HttpError::RequestHeaderSize {
            field_name,
            field_size,
        } => ErrorCode::HttpRequestHeaderSize(Some(FieldSizePayload {
            field_name,
            field_size,
        })),
        HttpError::RequestTrailerSectionSize(n) => ErrorCode::HttpRequestTrailerSectionSize(n),
        HttpError::RequestTrailerSize {
            field_name,
            field_size,
        } => ErrorCode::HttpRequestTrailerSize(FieldSizePayload {
            field_name,
            field_size,
        }),
        HttpError::ResponseIncomplete => ErrorCode::HttpResponseIncomplete,
        HttpError::ResponseHeaderSectionSize(n) => ErrorCode::HttpResponseHeaderSectionSize(n),
        HttpError::ResponseHeaderSize {
            field_name,
            field_size,
        } => ErrorCode::HttpResponseHeaderSize(FieldSizePayload {
            field_name,
            field_size,
        }),
        HttpError::ResponseBodySize(n) => ErrorCode::HttpResponseBodySize(n),
        HttpError::ResponseTrailerSectionSize(n) => ErrorCode::HttpResponseTrailerSectionSize(n),
        HttpError::ResponseTrailerSize {
            field_name,
            field_size,
        } => ErrorCode::HttpResponseTrailerSize(FieldSizePayload {
            field_name,
            field_size,
        }),
        HttpError::ResponseTransferCoding(s) => ErrorCode::HttpResponseTransferCoding(s),
        HttpError::ResponseContentCoding(s) => ErrorCode::HttpResponseContentCoding(s),
        HttpError::ResponseTimeout => ErrorCode::HttpResponseTimeout,
        HttpError::UpgradeFailed => ErrorCode::HttpUpgradeFailed,
        HttpError::ProtocolError => ErrorCode::HttpProtocolError,
        HttpError::LoopDetected => ErrorCode::LoopDetected,
        HttpError::ConfigurationError => ErrorCode::ConfigurationError,
        HttpError::InternalError(msg) => ErrorCode::InternalError(msg),
    }
}

pub(crate) fn from_wit_error_code(err: ErrorCode) -> HttpError {
    match err {
        ErrorCode::DnsTimeout => HttpError::DnsTimeout,
        ErrorCode::DnsError(p) => HttpError::DnsError {
            rcode: p.rcode,
            info_code: p.info_code,
        },
        ErrorCode::DestinationNotFound => HttpError::DestinationNotFound,
        ErrorCode::DestinationUnavailable => HttpError::DestinationUnavailable,
        ErrorCode::DestinationIpProhibited => HttpError::DestinationIpProhibited,
        ErrorCode::DestinationIpUnroutable => HttpError::DestinationIpUnroutable,
        ErrorCode::ConnectionRefused => HttpError::ConnectionRefused,
        ErrorCode::ConnectionTerminated => HttpError::ConnectionTerminated,
        ErrorCode::ConnectionTimeout => HttpError::ConnectionTimeout,
        ErrorCode::ConnectionReadTimeout => HttpError::ConnectionReadTimeout,
        ErrorCode::ConnectionWriteTimeout => HttpError::ConnectionWriteTimeout,
        ErrorCode::ConnectionLimitReached => HttpError::ConnectionLimitReached,
        ErrorCode::TlsProtocolError => HttpError::TlsProtocolError,
        ErrorCode::TlsCertificateError => HttpError::TlsCertificateError,
        ErrorCode::TlsAlertReceived(p) => HttpError::TlsAlertReceived {
            alert_id: p.alert_id,
            alert_message: p.alert_message,
        },
        ErrorCode::HttpRequestDenied => HttpError::RequestDenied,
        ErrorCode::HttpRequestLengthRequired => HttpError::RequestLengthRequired,
        ErrorCode::HttpRequestBodySize(n) => HttpError::RequestBodySize(n),
        ErrorCode::HttpRequestMethodInvalid => HttpError::RequestMethodInvalid,
        ErrorCode::HttpRequestUriInvalid => HttpError::RequestUriInvalid,
        ErrorCode::HttpRequestUriTooLong => HttpError::RequestUriTooLong,
        ErrorCode::HttpRequestHeaderSectionSize(n) => HttpError::RequestHeaderSectionSize(n),
        ErrorCode::HttpRequestHeaderSize(p) => HttpError::RequestHeaderSize {
            field_name: p.as_ref().and_then(|f| f.field_name.clone()),
            field_size: p.and_then(|f| f.field_size),
        },
        ErrorCode::HttpRequestTrailerSectionSize(n) => HttpError::RequestTrailerSectionSize(n),
        ErrorCode::HttpRequestTrailerSize(p) => HttpError::RequestTrailerSize {
            field_name: p.field_name,
            field_size: p.field_size,
        },
        ErrorCode::HttpResponseIncomplete => HttpError::ResponseIncomplete,
        ErrorCode::HttpResponseHeaderSectionSize(n) => HttpError::ResponseHeaderSectionSize(n),
        ErrorCode::HttpResponseHeaderSize(p) => HttpError::ResponseHeaderSize {
            field_name: p.field_name,
            field_size: p.field_size,
        },
        ErrorCode::HttpResponseBodySize(n) => HttpError::ResponseBodySize(n),
        ErrorCode::HttpResponseTrailerSectionSize(n) => HttpError::ResponseTrailerSectionSize(n),
        ErrorCode::HttpResponseTrailerSize(p) => HttpError::ResponseTrailerSize {
            field_name: p.field_name,
            field_size: p.field_size,
        },
        ErrorCode::HttpResponseTransferCoding(s) => HttpError::ResponseTransferCoding(s),
        ErrorCode::HttpResponseContentCoding(s) => HttpError::ResponseContentCoding(s),
        ErrorCode::HttpResponseTimeout => HttpError::ResponseTimeout,
        ErrorCode::HttpUpgradeFailed => HttpError::UpgradeFailed,
        ErrorCode::HttpProtocolError => HttpError::ProtocolError,
        ErrorCode::LoopDetected => HttpError::LoopDetected,
        ErrorCode::ConfigurationError => HttpError::ConfigurationError,
        ErrorCode::InternalError(msg) => HttpError::InternalError(msg),
    }
}
