//! The CMS signature of a library's code directory, as Apple's `codesign` writes it: SignedData
//! with the code directory as its detached content, the signer's certificate and Apple's
//! intermediate and root beside it, and one signer whose signed attributes carry, besides CMS's
//! own, the code directory's hashes in Apple's two attributes, which the system checks against
//! the code directory it hashes. RSA with SHA-256, as Apple's developer certificates take.
//!
//! The invariant: the signed attributes are signed as the DER `SET` they are encoded as in the
//! signer's `[0]`, in DER's order.

use std::time::SystemTime;

use base64::Engine as _;
use der::Encode;
use der::asn1::{ObjectIdentifier, UtcTime};
use rsa::pkcs1v15::SigningKey;
use rsa::signature::{SignatureEncoding, Signer};
use sha2::{Digest, Sha256};

use super::identity::SigningIdentity;

const SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
const DATA: &str = "1.2.840.113549.1.7.1";
const CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
const MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
const SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
const SHA256_ALGORITHM: &str = "2.16.840.1.101.3.4.2.1";
const SHA256_WITH_RSA: &str = "1.2.840.113549.1.1.11";
/// Apple's attribute of the code directories' truncated hashes, as a property list.
const CODE_DIRECTORY_HASHES: &str = "1.2.840.113635.100.9.1";
/// Apple's attribute of the code directory's hash and its algorithm.
const CODE_DIRECTORY_HASH: &str = "1.2.840.113635.100.9.2";

/// How much longer than its certificates a signature by `identity` is at most: the signed
/// attributes, the RSA signature and the structure around them.
pub(super) fn size_bound(identity: &SigningIdentity) -> usize {
    let certificates: usize = identity.certificates().map(<[u8]>::len).sum();
    certificates + identity.issuer_and_serial.len() + 2048
}

/// The signature of `code_directory`, whose SHA-256 is `code_directory_hash`, by `identity`.
pub(super) fn signature(
    code_directory: &[u8],
    code_directory_hash: [u8; 32],
    identity: &SigningIdentity,
) -> anyhow::Result<Vec<u8>> {
    let now = UtcTime::from_system_time(SystemTime::now())?.to_der()?;
    let attributes = sorted([
        attribute(CONTENT_TYPE, &oid(DATA)),
        attribute(SIGNING_TIME, &now),
        attribute(MESSAGE_DIGEST, &octets(&Sha256::digest(code_directory))),
        attribute(
            CODE_DIRECTORY_HASH,
            &sequence(&[oid(SHA256_ALGORITHM), octets(&code_directory_hash)]),
        ),
        attribute(
            CODE_DIRECTORY_HASHES,
            &octets(hashes_list(&code_directory_hash).as_bytes()),
        ),
    ]);
    let signed = tlv(0x31, &attributes);
    let signer = SigningKey::<Sha256>::new(identity.key.clone());
    let rsa_signature = signer.try_sign(&signed)?.to_vec();
    let signer_info = sequence(&[
        integer_one(),
        identity.issuer_and_serial.clone(),
        algorithm(SHA256_ALGORITHM),
        tlv(0xa0, &attributes),
        algorithm(SHA256_WITH_RSA),
        octets(&rsa_signature),
    ]);
    let certificates: Vec<u8> = identity.certificates().flatten().copied().collect();
    let signed_data = sequence(&[
        integer_one(),
        tlv(0x31, &algorithm(SHA256_ALGORITHM)),
        sequence(&[oid(DATA)]),
        tlv(0xa0, &certificates),
        tlv(0x31, &signer_info),
    ]);
    Ok(sequence(&[oid(SIGNED_DATA), tlv(0xa0, &signed_data)]))
}

/// The property list of Apple's [`CODE_DIRECTORY_HASHES`]: the hash truncated to 20 bytes.
fn hashes_list(code_directory_hash: &[u8; 32]) -> String {
    let truncated = base64::engine::general_purpose::STANDARD.encode(&code_directory_hash[..20]);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST \
         1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n\
         <dict>\n\t<key>cdhashes</key>\n\t<array>\n\t\t<data>\n\t\t{truncated}\n\t\t</data>\n\t\
         </array>\n</dict>\n</plist>\n"
    )
}

/// An attribute of the type `id` with the one value `value`, DER.
fn attribute(id: &str, value: &[u8]) -> Vec<u8> {
    sequence(&[oid(id), tlv(0x31, value)])
}

/// `attributes`' encodings concatenated in DER's order of a `SET OF`.
fn sorted<const N: usize>(mut attributes: [Vec<u8>; N]) -> Vec<u8> {
    attributes.sort();
    attributes.concat()
}

fn algorithm(id: &str) -> Vec<u8> {
    sequence(&[oid(id), vec![0x05, 0x00]])
}

fn oid(id: &str) -> Vec<u8> {
    ObjectIdentifier::new_unwrap(id)
        .to_der()
        .expect("an object identifier encodes")
}

fn integer_one() -> Vec<u8> {
    vec![0x02, 0x01, 0x01]
}

fn octets(bytes: &[u8]) -> Vec<u8> {
    tlv(0x04, bytes)
}

fn sequence(items: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &items.concat())
}

/// A DER tag, its content's length and its content.
pub(super) fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut encoded = vec![tag];
    let length = content.len();
    if length < 0x80 {
        encoded.push(length as u8);
    } else {
        let bytes: Vec<u8> = (length.to_be_bytes().into_iter())
            .skip_while(|byte| *byte == 0)
            .collect();
        encoded.push(0x80 | bytes.len() as u8);
        encoded.extend(bytes);
    }
    encoded.extend_from_slice(content);
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list apple-codesign wrote in the signature of the library Hummingbird's code was signed
    /// in on an iPad, which iOS accepted.
    const ACCEPTED_HASHES_LIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>cdhashes</key>\n\t<array>\n\t\t<data>\n\t\tk2UAiAoqB0YnTN9cv4SG1Aym6os=\n\t\t</data>\n\t</array>\n</dict>\n</plist>\n";

    #[test]
    fn the_hashes_list_is_the_one_ios_accepted() {
        let hash: [u8; 32] = core::array::from_fn(|i| {
            [
                0x93, 0x65, 0x00, 0x88, 0x0a, 0x2a, 0x07, 0x46, 0x27, 0x4c, 0xdf, 0x5c, 0xbf, 0x84,
                0x86, 0xd4, 0x0c, 0xa6, 0xea, 0x8b, 0x15, 0x5c, 0x76, 0x31, 0xca, 0x5e, 0xa8, 0xa4,
                0xaf, 0x82, 0x91, 0x67,
            ][i]
        });

        assert_eq!(hashes_list(&hash), ACCEPTED_HASHES_LIST);
    }

    #[test]
    fn a_long_content_takes_a_long_length() {
        assert_eq!(&tlv(0x04, &[0; 300])[..4], &[0x04, 0x82, 0x01, 0x2c]);
    }
}
