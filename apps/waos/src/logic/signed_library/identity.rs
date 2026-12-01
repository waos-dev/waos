//! The identity a library is signed with: a developer certificate and its RSA key, as a store
//! that sideloads apps exports them in a `.p12` (PKCS #12). AltStore and SideStore make theirs with
//! OpenSSL 3, which encrypts with PBES2 (AES-256 under PBKDF2) and checks the password with a
//! SHA-256 MAC; older tools encrypt with PKCS #12's own triple DES and RC2 and a SHA-1 MAC, which
//! are read only where the MAC is SHA-1.
//!
//! The invariants: the password is checked by the `.p12`'s MAC before anything is decrypted, so
//! a wrong one is said as such; and the team is the certificate's, never one the `.p12` names
//! beside it.

use der::asn1::{Any, ObjectIdentifier, OctetString};
use der::{Decode, Encode, Sequence};
use hmac::{Hmac, KeyInit, Mac};
use rsa::PrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;
use x509_cert::spki::AlgorithmIdentifierOwned;

/// The developer certificate and key a library is signed with.
pub(crate) struct SigningIdentity {
    /// The certificate's team, its subject's organizational unit.
    pub(crate) team: String,
    /// The certificate's common name, as `Apple Development: … (…)`.
    pub(crate) common_name: String,
    pub(super) certificate: Vec<u8>,
    /// Apple's intermediate that issued it and Apple's root, where they are Apple's known ones.
    pub(super) chain: Vec<&'static [u8]>,
    /// The signer's issuer and serial number, as CMS names it.
    pub(super) issuer_and_serial: Vec<u8>,
    pub(super) key: PrivateKey,
}

/// Why a `.p12` gives no identity.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IdentityError {
    /// Its MAC does not match the password.
    WrongPassword,
    /// Not a `.p12` of a certificate and an RSA key this reads, with why.
    Unreadable(String),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IdentityError::WrongPassword => {
                f.write_str("the certificate's password is not this one")
            }
            IdentityError::Unreadable(why) => write!(f, "the certificate cannot be read: {why}"),
        }
    }
}

impl std::error::Error for IdentityError {}

fn unreadable(why: impl std::fmt::Display) -> IdentityError {
    IdentityError::Unreadable(why.to_string())
}

/// Apple's developer intermediates and root, which a signature carries beside the certificate.
const APPLE_INTERMEDIATES: [&[u8]; 4] = [
    include_bytes!("apple-certificates/AppleWWDRCAG3.cer"),
    include_bytes!("apple-certificates/AppleWWDRCAG4.cer"),
    include_bytes!("apple-certificates/AppleWWDRCAG5.cer"),
    include_bytes!("apple-certificates/AppleWWDRCAG6.cer"),
];
const APPLE_ROOT: &[u8] = include_bytes!("apple-certificates/AppleIncRootCertificate.cer");

impl SigningIdentity {
    /// The identity in `p12`, opened with `password`.
    pub(crate) fn from_p12(p12: &[u8], password: &str) -> Result<SigningIdentity, IdentityError> {
        let (certificate, key) = certificate_and_key(p12, password)?;
        let parsed = Certificate::from_der(&certificate).map_err(unreadable)?;
        let tbs = parsed.tbs_certificate();
        let attribute = |oid: &str| -> Option<String> {
            let oid = ObjectIdentifier::new_unwrap(oid);
            (tbs.subject().as_ref().iter())
                .flat_map(|rdn| rdn.as_ref().iter())
                .find(|attribute| attribute.oid == oid)
                .and_then(|attribute| String::from_utf8(attribute.value.value().to_vec()).ok())
        };
        let team = attribute("2.5.4.11").ok_or_else(|| unreadable("no team in the certificate"))?;
        let common_name =
            attribute("2.5.4.3").ok_or_else(|| unreadable("no name in the certificate"))?;
        let issuer = tbs.issuer().to_der().map_err(unreadable)?;
        let serial = tbs.serial_number().to_der().map_err(unreadable)?;
        Ok(SigningIdentity {
            team,
            common_name,
            chain: apple_chain(&issuer),
            issuer_and_serial: super::cms::tlv(0x30, &[issuer, serial].concat()),
            certificate,
            key: PrivateKey::from_pkcs8_der(&key).map_err(unreadable)?,
        })
    }

    /// The team a signature names: the certificate's, where Apple issued it, by one of Apple's
    /// developer intermediates.
    pub(super) fn apple_team(&self) -> Option<&str> {
        (!self.chain.is_empty()).then_some(self.team.as_str())
    }

    /// The certificates a signature carries: Apple's chain, then the certificate.
    pub(super) fn certificates(&self) -> impl Iterator<Item = &[u8]> {
        self.chain
            .iter()
            .copied()
            .chain([self.certificate.as_slice()])
    }
}

/// Apple's intermediate whose subject is `issuer`, and Apple's root where it issued that one.
fn apple_chain(issuer: &[u8]) -> Vec<&'static [u8]> {
    let subject_and_issuer = |der: &[u8]| {
        let parsed = Certificate::from_der(der).ok()?;
        let tbs = parsed.tbs_certificate();
        Some((tbs.subject().to_der().ok()?, tbs.issuer().to_der().ok()?))
    };
    let Some(intermediate) = APPLE_INTERMEDIATES
        .into_iter()
        .find(|der| subject_and_issuer(der).is_some_and(|(subject, _)| subject == issuer))
    else {
        return Vec::new();
    };
    let root = subject_and_issuer(APPLE_ROOT).map(|(subject, _)| subject);
    let issued_by_root = subject_and_issuer(intermediate).map(|(_, issuer)| issuer) == root;
    [intermediate]
        .into_iter()
        .chain(issued_by_root.then_some(APPLE_ROOT))
        .collect()
}

#[derive(Sequence)]
struct Pfx {
    version: u8,
    auth_safe: ContentInfo,
    mac_data: Option<MacData>,
}

#[derive(Sequence)]
struct ContentInfo {
    content_type: ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT", optional = "true")]
    content: Option<Any>,
}

#[derive(Sequence)]
struct MacData {
    mac: DigestInfo,
    salt: OctetString,
    #[asn1(default = "one")]
    iterations: u32,
}

fn one() -> u32 {
    1
}

#[derive(Sequence)]
struct DigestInfo {
    algorithm: AlgorithmIdentifierOwned,
    digest: OctetString,
}

#[derive(Sequence)]
struct EncryptedData {
    version: u8,
    content: EncryptedContentInfo,
}

#[derive(Sequence)]
struct EncryptedContentInfo {
    content_type: ObjectIdentifier,
    algorithm: AlgorithmIdentifierOwned,
    #[asn1(context_specific = "0", tag_mode = "IMPLICIT", optional = "true")]
    encrypted: Option<OctetString>,
}

#[derive(Sequence)]
struct SafeBag {
    id: ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT")]
    value: Any,
    attributes: Option<Any>,
}

#[derive(Sequence)]
struct CertBag {
    id: ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT")]
    value: OctetString,
}

/// PKCS #8's EncryptedPrivateKeyInfo, as a shrouded key bag holds it.
#[derive(Sequence)]
struct EncryptedKey {
    algorithm: AlgorithmIdentifierOwned,
    data: OctetString,
}

#[derive(Sequence)]
struct LegacyParameters {
    salt: OctetString,
    iterations: u32,
}

const ID_DATA: &str = "1.2.840.113549.1.7.1";
const ID_ENCRYPTED_DATA: &str = "1.2.840.113549.1.7.6";
const CERT_BAG: &str = "1.2.840.113549.1.12.10.1.3";
const SHROUDED_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.2";
const X509_CERTIFICATE: &str = "1.2.840.113549.1.9.22.1";
const SHA1_ALGORITHM: &str = "1.3.14.3.2.26";
const SHA256_ALGORITHM: &str = "2.16.840.1.101.3.4.2.1";
const PBES2: &str = "1.2.840.113549.1.5.13";
const LEGACY_TRIPLE_DES: &str = "1.2.840.113549.1.12.1.3";
const LEGACY_RC2_128: &str = "1.2.840.113549.1.12.1.5";
const LEGACY_RC2_40: &str = "1.2.840.113549.1.12.1.6";

/// The MAC a `.p12` is checked with, which decides the ciphers it may use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MacKind {
    /// OpenSSL 3's: PBES2 alone.
    Sha256,
    /// Older tools': PKCS #12's own ciphers too.
    Sha1,
}

/// The certificate's DER and the key's PKCS #8 DER in `p12`.
fn certificate_and_key(p12: &[u8], password: &str) -> Result<(Vec<u8>, Vec<u8>), IdentityError> {
    let pfx = Pfx::from_der(p12).map_err(unreadable)?;
    let auth_safe = data_of(&pfx.auth_safe)?;
    let mac = pfx.mac_data.ok_or_else(|| unreadable("no MAC"))?;
    let kind = check_mac(&mac, &auth_safe, password)?;
    let infos = Vec::<ContentInfo>::from_der(&auth_safe).map_err(unreadable)?;
    let (mut certificate, mut key) = (None, None);
    for info in &infos {
        let contents = match info.content_type.to_string().as_str() {
            ID_DATA => data_of(info)?,
            ID_ENCRYPTED_DATA => {
                let encrypted: EncryptedData = (info.content.as_ref())
                    .ok_or_else(|| unreadable("no encrypted data"))?
                    .decode_as()
                    .map_err(unreadable)?;
                let content = encrypted.content;
                let ciphertext = content
                    .encrypted
                    .ok_or_else(|| unreadable("nothing encrypted"))?;
                decrypt(&content.algorithm, ciphertext.as_bytes(), password, kind)?
            }
            other => return Err(unreadable(format!("content of type {other}"))),
        };
        for bag in Vec::<SafeBag>::from_der(&contents).map_err(unreadable)? {
            let value = bag.value.to_der().map_err(unreadable)?;
            match bag.id.to_string().as_str() {
                CERT_BAG if certificate.is_none() => {
                    let bag = CertBag::from_der(&value).map_err(unreadable)?;
                    if bag.id.to_string() == X509_CERTIFICATE {
                        certificate = Some(bag.value.as_bytes().to_vec());
                    }
                }
                SHROUDED_KEY_BAG if key.is_none() => {
                    let shrouded = EncryptedKey::from_der(&value).map_err(unreadable)?;
                    key = Some(decrypt(
                        &shrouded.algorithm,
                        shrouded.data.as_bytes(),
                        password,
                        kind,
                    )?);
                }
                _ => {}
            }
        }
    }
    Ok((
        certificate.ok_or_else(|| unreadable("no certificate"))?,
        key.ok_or_else(|| unreadable("no key"))?,
    ))
}

/// The bytes of `info`'s data: the contents of the octet string it holds.
fn data_of(info: &ContentInfo) -> Result<Vec<u8>, IdentityError> {
    let content = info.content.as_ref().ok_or_else(|| unreadable("no data"))?;
    let octets: OctetString = content.decode_as().map_err(unreadable)?;
    Ok(octets.into_bytes().into_vec())
}

/// Checks `mac` over `content` with `password`, as PKCS #12 keys a MAC: by its KDF over the
/// password as a BMPString. An empty password is tried as an empty BMPString and as none, as
/// OpenSSL does.
fn check_mac(mac: &MacData, content: &[u8], password: &str) -> Result<MacKind, IdentityError> {
    let salt = mac.salt.as_bytes();
    let expected = mac.mac.digest.as_bytes();
    let passwords = std::iter::once(bmp(password)).chain(password.is_empty().then(Vec::new));
    let algorithm = mac.mac.algorithm.oid.to_string();
    for password in passwords {
        let matches = match algorithm.as_str() {
            SHA256_ALGORITHM => {
                let key = kdf::<Sha256>(&password, salt, mac.iterations, 3, 32);
                let mut hmac =
                    <Hmac<Sha256> as KeyInit>::new_from_slice(&key).map_err(unreadable)?;
                hmac.update(content);
                hmac.verify_slice(expected).is_ok()
            }
            SHA1_ALGORITHM => {
                let key = kdf::<Sha1>(&password, salt, mac.iterations, 3, 20);
                let mut hmac = <Hmac<Sha1> as KeyInit>::new_from_slice(&key).map_err(unreadable)?;
                hmac.update(content);
                hmac.verify_slice(expected).is_ok()
            }
            other => return Err(unreadable(format!("a MAC of {other}"))),
        };
        if matches {
            return Ok(if algorithm == SHA256_ALGORITHM {
                MacKind::Sha256
            } else {
                MacKind::Sha1
            });
        }
    }
    Err(IdentityError::WrongPassword)
}

/// `ciphertext` decrypted as `algorithm` says: PBES2, or, in a `.p12` with a SHA-1 MAC, PKCS
/// #12's own triple DES or RC2.
fn decrypt(
    algorithm: &AlgorithmIdentifierOwned,
    ciphertext: &[u8],
    password: &str,
    kind: MacKind,
) -> Result<Vec<u8>, IdentityError> {
    let id = algorithm.oid.to_string();
    if id == PBES2 {
        let scheme = pkcs5::EncryptionScheme::from_der(&algorithm.to_der().map_err(unreadable)?)
            .map_err(unreadable)?;
        return scheme.decrypt(password, ciphertext).map_err(unreadable);
    }
    if kind != MacKind::Sha1 {
        return Err(unreadable(format!("{id} in a .p12 whose MAC is not SHA-1")));
    }
    let parameters: LegacyParameters = (algorithm.parameters.as_ref())
        .ok_or_else(|| unreadable("no parameters"))?
        .decode_as()
        .map_err(unreadable)?;
    let password = bmp(password);
    let derive = |id, size| {
        kdf::<Sha1>(
            &password,
            parameters.salt.as_bytes(),
            parameters.iterations,
            id,
            size,
        )
    };
    let decrypted = match id.as_str() {
        LEGACY_TRIPLE_DES => legacy::triple_des(&derive(1, 24), &derive(2, 8), ciphertext),
        LEGACY_RC2_128 => legacy::rc2(&derive(1, 16), 128, &derive(2, 8), ciphertext),
        LEGACY_RC2_40 => legacy::rc2(&derive(1, 5), 40, &derive(2, 8), ciphertext),
        other => return Err(unreadable(format!("a cipher of {other}"))),
    };
    decrypted.ok_or(IdentityError::WrongPassword)
}

/// PKCS #12's own ciphers, in CBC with PKCS #7 padding.
mod legacy {
    use cbc::cipher::block_padding::Pkcs7;
    use cbc::cipher::{BlockModeDecrypt, InnerIvInit, KeyIvInit};

    pub(super) fn triple_des(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Option<Vec<u8>> {
        let decryptor = cbc::Decryptor::<des::TdesEde3>::new_from_slices(key, iv).ok()?;
        decryptor.decrypt_padded_vec::<Pkcs7>(ciphertext).ok()
    }

    pub(super) fn rc2(
        key: &[u8],
        effective_bits: usize,
        iv: &[u8],
        ciphertext: &[u8],
    ) -> Option<Vec<u8>> {
        let cipher = rc2::Rc2::new_with_eff_key_len(key, effective_bits);
        let decryptor = cbc::Decryptor::inner_iv_slice_init(cipher, iv).ok()?;
        decryptor.decrypt_padded_vec::<Pkcs7>(ciphertext).ok()
    }
}

/// `password` as PKCS #12's BMPString: UTF-16 big-endian with a closing zero.
fn bmp(password: &str) -> Vec<u8> {
    (password.encode_utf16().chain([0]))
        .flat_map(u16::to_be_bytes)
        .collect()
}

/// PKCS #12's key derivation (RFC 7292, appendix B.2) of `size` bytes for purpose `id` (1 a key,
/// 2 an IV, 3 a MAC's key), with `D`, whose blocks are 64 bytes, as SHA-1's and SHA-256's are.
fn kdf<D: Digest>(password: &[u8], salt: &[u8], iterations: u32, id: u8, size: usize) -> Vec<u8> {
    const BLOCK: usize = 64;
    let repeated = |bytes: &[u8]| -> Vec<u8> {
        if bytes.is_empty() {
            return Vec::new();
        }
        (bytes.iter().copied().cycle())
            .take(bytes.len().div_ceil(BLOCK) * BLOCK)
            .collect()
    };
    let mut input = [repeated(salt), repeated(password)].concat();
    let mut output = Vec::with_capacity(size);
    loop {
        let mut hashed = D::new()
            .chain_update([id; BLOCK])
            .chain_update(&input)
            .finalize()
            .to_vec();
        for _ in 1..iterations {
            hashed = D::digest(&hashed).to_vec();
        }
        output.extend_from_slice(&hashed);
        if output.len() >= size {
            output.truncate(size);
            return output;
        }
        let filler: Vec<u8> = hashed.iter().copied().cycle().take(BLOCK).collect();
        for block in input.chunks_mut(BLOCK) {
            let mut carry = 1u16;
            for (byte, add) in block.iter_mut().zip(&filler).rev() {
                let sum = u16::from(*byte) + u16::from(*add) + carry;
                *byte = sum as u8;
                carry = sum >> 8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made with OpenSSL 3.6 from a throwaway self-signed RSA key and certificate whose subject is
    /// `CN=Apple Development: Test (TESTER0001), OU=TESTTEAM01`, password `123123`:
    /// `openssl pkcs12 -export`, its defaults (PBES2, AES-256, a SHA-256 MAC), as AltStore makes
    /// one; and with `-legacy` (triple DES, RC2-40, a SHA-1 MAC), as older tools do.
    const MODERN: &[u8] = include_bytes!("test-certificates/modern.p12");
    const LEGACY: &[u8] = include_bytes!("test-certificates/legacy.p12");

    #[test]
    fn an_openssl_3_p12_gives_its_certificate_s_team_and_name() {
        let identity = SigningIdentity::from_p12(MODERN, "123123").unwrap();

        assert_eq!(identity.team, "TESTTEAM01");
        assert_eq!(identity.common_name, "Apple Development: Test (TESTER0001)");
    }

    #[test]
    fn a_legacy_p12_with_a_sha1_mac_gives_its_certificate_s_team() {
        let identity = SigningIdentity::from_p12(LEGACY, "123123").unwrap();

        assert_eq!(identity.team, "TESTTEAM01");
    }

    #[test]
    fn a_wrong_password_is_said_as_such() {
        let refused = SigningIdentity::from_p12(MODERN, "321321").err();

        assert_eq!(refused, Some(IdentityError::WrongPassword));
    }
}
