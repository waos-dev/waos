//! Pure conversions between `std::net` / `waos-cap-sockets` and WASI 0.3 `wasi:sockets`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

use waos_cap_sockets::{LookupError, SocketError};

use crate::bindings::wasi::sockets::ip_name_lookup::ErrorCode as LookupErrorCode;
use crate::bindings::wasi::sockets::types::{
    ErrorCode, IpAddress, IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, Ipv6SocketAddress,
};

pub(crate) fn from_wit_addr(addr: IpSocketAddress) -> SocketAddr {
    match addr {
        IpSocketAddress::Ipv4(v4) => {
            let (a, b, c, d) = v4.address;
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(a, b, c, d), v4.port))
        }
        IpSocketAddress::Ipv6(v6) => {
            let (a, b, c, d, e, f, g, h) = v6.address;
            SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::new(a, b, c, d, e, f, g, h),
                v6.port,
                v6.flow_info,
                v6.scope_id,
            ))
        }
    }
}

pub(crate) fn to_wit_addr(addr: SocketAddr) -> IpSocketAddress {
    match addr {
        SocketAddr::V4(v4) => {
            let [a, b, c, d] = v4.ip().octets();
            IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: v4.port(),
                address: (a, b, c, d),
            })
        }
        SocketAddr::V6(v6) => {
            let [a, b, c, d, e, f, g, h] = v6.ip().segments();
            IpSocketAddress::Ipv6(Ipv6SocketAddress {
                port: v6.port(),
                flow_info: v6.flowinfo(),
                address: (a, b, c, d, e, f, g, h),
                scope_id: v6.scope_id(),
            })
        }
    }
}

pub(crate) fn to_wit_ip(ip: IpAddr) -> IpAddress {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            IpAddress::Ipv4((a, b, c, d))
        }
        IpAddr::V6(v6) => {
            let [a, b, c, d, e, f, g, h] = v6.segments();
            IpAddress::Ipv6((a, b, c, d, e, f, g, h))
        }
    }
}

pub(crate) fn family_matches(family: IpAddressFamily, addr: SocketAddr) -> bool {
    matches!(
        (family, addr),
        (IpAddressFamily::Ipv4, SocketAddr::V4(_)) | (IpAddressFamily::Ipv6, SocketAddr::V6(_))
    )
}

pub(crate) fn unspecified_addr(family: IpAddressFamily) -> SocketAddr {
    match family {
        IpAddressFamily::Ipv4 => SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        IpAddressFamily::Ipv6 => SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0)),
    }
}

pub(crate) fn to_error_code(err: SocketError) -> ErrorCode {
    match err {
        SocketError::AccessDenied | SocketError::Revoked => ErrorCode::AccessDenied,
        SocketError::NotSupported => ErrorCode::NotSupported,
        SocketError::InvalidArgument => ErrorCode::InvalidArgument,
        SocketError::OutOfMemory => ErrorCode::OutOfMemory,
        SocketError::Timeout => ErrorCode::Timeout,
        SocketError::InvalidState => ErrorCode::InvalidState,
        SocketError::AddressNotBindable => ErrorCode::AddressNotBindable,
        SocketError::AddressInUse => ErrorCode::AddressInUse,
        SocketError::RemoteUnreachable => ErrorCode::RemoteUnreachable,
        SocketError::ConnectionRefused => ErrorCode::ConnectionRefused,
        SocketError::ConnectionBroken => ErrorCode::ConnectionBroken,
        SocketError::ConnectionReset => ErrorCode::ConnectionReset,
        SocketError::ConnectionAborted => ErrorCode::ConnectionAborted,
        SocketError::DatagramTooLarge => ErrorCode::DatagramTooLarge,
        SocketError::Other(msg) => ErrorCode::Other(Some(msg)),
    }
}

pub(crate) fn to_lookup_error(err: LookupError) -> LookupErrorCode {
    match err {
        LookupError::AccessDenied | LookupError::Revoked => LookupErrorCode::AccessDenied,
        LookupError::InvalidArgument => LookupErrorCode::InvalidArgument,
        LookupError::NameUnresolvable => LookupErrorCode::NameUnresolvable,
        LookupError::TemporaryResolverFailure => LookupErrorCode::TemporaryResolverFailure,
        LookupError::PermanentResolverFailure => LookupErrorCode::PermanentResolverFailure,
        LookupError::Other(msg) => LookupErrorCode::Other(Some(msg)),
    }
}
