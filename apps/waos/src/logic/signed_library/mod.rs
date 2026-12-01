//! A library of an app's code signed on an iPhone or iPad with the user's developer certificate,
//! as LiveContainer signs its guests, since iOS runs native code only from a signed library: the
//! code wasmtime compiled in a Mach-O dylib (`mach_o`), signed as Apple's `codesign` signs a
//! developer's library (`code_signature`, `cms`) by the identity a store that sideloads apps
//! exports (`identity`). The system checks the signature as it loads the library, against the
//! provisioning profile WaOS was installed with, which names the certificate and WaOS's bundle id.
//!
//! The invariant: a library is signed under WaOS's own bundle id and by a certificate of WaOS's
//! team, or the system matches it with no profile and refuses it.

mod cms;
mod code_signature;
mod identity;
mod mach_o;
pub(crate) mod provisioning;

use std::ops::Range;

use sha2::{Digest, Sha256};

pub(crate) use identity::SigningIdentity;

/// The name a library of code gives itself; the system loads it by its path.
const INSTALL_NAME: &str = "@rpath/waos-code.dylib";

/// `code`, what wasmtime compiled, in a library signed by `identity` as `identifier`, WaOS's
/// bundle id.
pub(crate) fn signed_library(
    code: &[u8],
    identity: &SigningIdentity,
    identifier: &str,
) -> anyhow::Result<Vec<u8>> {
    let signed_size = mach_o::signature_offset(code.len());
    let room = code_signature::room_for(signed_size, identity, identifier);
    let uuid: [u8; 16] = Sha256::digest(code)[..16].try_into()?;
    let library = mach_o::library(code, INSTALL_NAME, uuid, room);
    let signature = code_signature::signature(
        &library.unsigned,
        library.text_end,
        identity,
        identifier,
        room,
    )?;
    Ok([library.unsigned, signature].concat())
}

/// The code in `library`, a library [`signed_library`] wrote; none where it is no such library.
pub(crate) fn code_in(library: &[u8]) -> Option<&[u8]> {
    mach_o::code_in(library)
}

/// How many of a library's first bytes name where its signature is: its header's page.
pub(crate) const HEADER_SIZE: usize = mach_o::PAGE;

/// Where the signature of the library whose first [`HEADER_SIZE`] bytes are `header` is in it,
/// which the system is told as it checks it.
pub(crate) fn signature_in(header: &[u8]) -> Option<Range<usize>> {
    mach_o::signature_in(header)
}
