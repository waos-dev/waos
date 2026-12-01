//! The links a store that sideloads apps hands its developer certificate over by, as LiveContainer
//! asks for it: WaOS opens the store's `certificate` link with a callback template, the store asks
//! its user, and opens the callback with the certificate's `.p12`, in base64, and its password
//! filled in. AltStore Classic answers `altstore-classic://`, SideStore `sidestore://`; both open
//! `waos://certificate?cert=…&password=…`.
//!
//! The invariant: a callback is recognized by its scheme and host alone, before anything reads its
//! query, so whoever logs the links WaOS is opened with can leave it out whole.

use base64::Engine as _;

/// A store that sideloads apps and exports the certificate it signs them with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Store {
    AltStore,
    SideStore,
}

impl Store {
    /// Every store, in the order WaOS offers them.
    pub(crate) const ALL: [Store; 2] = [Store::AltStore, Store::SideStore];

    /// Its name, as its user knows it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Store::AltStore => "AltStore",
            Store::SideStore => "SideStore",
        }
    }

    /// The scheme of the links it answers.
    pub(crate) fn scheme(self) -> &'static str {
        match self {
            Store::AltStore => "altstore-classic",
            Store::SideStore => "sidestore",
        }
    }

    /// The link that asks it for its certificate, to be handed back by WaOS's callback.
    pub(crate) fn export_link(self) -> String {
        format!(
            "{}://certificate?callback_template={}",
            self.scheme(),
            percent_encoded(CALLBACK_TEMPLATE)
        )
    }
}

/// The link the store opens with the certificate, its placeholders filled in.
const CALLBACK_TEMPLATE: &str = "waos://certificate?cert=$(BASE64_CERT)&password=$(PASSWORD)";
const CALLBACK: &str = "waos://certificate?";

/// A certificate a store handed over: its `.p12` and the password it is encrypted with.
#[derive(PartialEq, Eq)]
pub(crate) struct ExportedCertificate {
    pub(crate) p12: Vec<u8>,
    pub(crate) password: String,
}

impl std::fmt::Debug for ExportedCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExportedCertificate { .. }")
    }
}

/// Whether `link` is a store's callback with a certificate, which no log may show.
pub(crate) fn is_certificate_callback(link: &str) -> bool {
    link.starts_with(CALLBACK)
}

/// The certificate in `link`, a store's callback; why there is none where it is malformed.
pub(crate) fn exported_certificate(link: &str) -> Result<ExportedCertificate, &'static str> {
    let query = link
        .strip_prefix(CALLBACK)
        .ok_or("not a certificate's callback")?;
    let encoded = query
        .strip_prefix("cert=")
        .ok_or("no certificate in the callback")?;
    // The base64 has no `&`; the password, filled in last, may have any character.
    let (certificate, password) = encoded
        .split_once("&password=")
        .ok_or("no password in the callback")?;
    let p12 = base64::engine::general_purpose::STANDARD
        .decode(percent_decoded(certificate).trim_ascii())
        .map_err(|_| "the certificate is not base64")?;
    let password =
        String::from_utf8(percent_decoded(password)).map_err(|_| "the password is not text")?;
    Ok(ExportedCertificate { p12, password })
}

/// `text` with every byte but an unreserved one (RFC 3986) as `%XX`.
fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// `text` with each `%XX` as its byte; anything else, `+` among it, as it is.
fn percent_decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                at += 3;
            }
            None => {
                decoded.push(bytes[at]);
                at += 1;
            }
        }
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `.p12`'s bytes whose base64 has `+`, `/` and `=`.
    const P12: &[u8] = &[0xfb, 0xff, 0xbf, 0x01];

    #[test]
    fn a_store_is_asked_with_the_callback_template_encoded() {
        assert_eq!(
            Store::AltStore.export_link(),
            "altstore-classic://certificate?callback_template=waos%3A%2F%2Fcertificate%3Fcert%3D%24%28BASE64_CERT%29%26password%3D%24%28PASSWORD%29"
        );
    }

    #[test]
    fn altstore_s_callback_with_the_base64_encoded_gives_the_certificate() {
        let link = "waos://certificate?cert=%2B%2F%2B%2FAQ%3D%3D&password=123123";

        let exported = exported_certificate(link).unwrap();

        assert_eq!(
            exported,
            ExportedCertificate {
                p12: P12.to_vec(),
                password: "123123".to_owned()
            }
        );
    }

    #[test]
    fn sidestore_s_callback_with_the_base64_as_it_is_gives_the_certificate() {
        let link = "waos://certificate?cert=+/+/AQ==&password=a&b";

        let exported = exported_certificate(link).unwrap();

        assert_eq!(
            exported,
            ExportedCertificate {
                p12: P12.to_vec(),
                password: "a&b".to_owned()
            }
        );
    }

    #[test]
    fn an_empty_password_is_one() {
        let exported = exported_certificate("waos://certificate?cert=+/+/AQ==&password=").unwrap();

        assert_eq!(exported.password, "");
    }

    #[test]
    fn only_the_certificate_s_callback_is_one() {
        assert!(is_certificate_callback(
            "waos://certificate?cert=x&password=y"
        ));
        assert!(!is_certificate_callback("https://waos.app/certificate"));
    }
}
