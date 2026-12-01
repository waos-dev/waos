//! A library's code signature, as Apple's `codesign` writes one for a developer's library: an
//! embedded signature holding its code directory, which hashes each 4 KiB page of the file before
//! the signature with SHA-256, its designated requirement, and a CMS signature of the code
//! directory by the signer's certificate (`cms`). The code directory names the library by
//! `identifier`, WaOS's bundle id, which the system matches with the provisioning profile WaOS
//! was installed with, and its team by the certificate's where Apple issued it, as `codesign`
//! does: a system refuses a team it cannot tie to Apple's certificate.
//!
//! The invariant: the signature is written into the room the library left for it, whose size was
//! fixed before the pages were hashed, since the file's header records it.

use sha2::{Digest, Sha256};

use super::cms;
use super::identity::SigningIdentity;

const EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
const CODE_DIRECTORY: u32 = 0xfade_0c02;
const REQUIREMENTS: u32 = 0xfade_0c01;
const REQUIREMENT: u32 = 0xfade_0c00;
const BLOB_WRAPPER: u32 = 0xfade_0b01;
/// The code directory's version with an executable segment's fields.
const VERSION: u32 = 0x20400;
const CODE_DIRECTORY_HEADER: usize = 88;
/// Slot 1 is the Info.plist's hash, none for a library; slot 2 the requirements'.
const SPECIAL_SLOTS: usize = 2;
const HASH_SIZE: usize = 32;
const SHA256: u8 = 2;
const PAGE_SHIFT: u8 = 12;
const PAGE_SIZE: usize = 1 << PAGE_SHIFT;
/// The designated requirement's slot in the requirements, and the code directory's, the
/// requirements' and the CMS signature's in the embedded signature.
const DESIGNATED: u32 = 3;
const SLOT_CODE_DIRECTORY: u32 = 0;
const SLOT_REQUIREMENTS: u32 = 2;
const SLOT_SIGNATURE: u32 = 0x10000;

/// The room a library leaves for a signature of `code_size` bytes of file by `identity` as
/// `identifier`: its exact size but the CMS signature's, which is bounded by its certificates.
pub(super) fn room_for(code_size: usize, identity: &SigningIdentity, identifier: &str) -> usize {
    let code_directory = code_directory_size(code_size, identifier, identity.apple_team());
    let requirements = requirements(identifier, &identity.common_name).len();
    let signature = 8 + cms::size_bound(identity);
    (12 + 3 * 8 + code_directory + requirements + signature).next_multiple_of(16)
}

/// The signature of `file`, the library's bytes before its signature, whose `__TEXT` ends at
/// `text_end`, signed by `identity` as `identifier`, padded to `room` bytes.
pub(super) fn signature(
    file: &[u8],
    text_end: usize,
    identity: &SigningIdentity,
    identifier: &str,
    room: usize,
) -> anyhow::Result<Vec<u8>> {
    let requirements = requirements(identifier, &identity.common_name);
    let code_directory = code_directory(
        file,
        text_end,
        identifier,
        identity.apple_team(),
        &requirements,
    );
    let code_directory_hash: [u8; 32] = Sha256::digest(&code_directory).into();
    let cms = cms::signature(&code_directory, code_directory_hash, identity)?;
    let blobs = [
        (SLOT_CODE_DIRECTORY, code_directory),
        (SLOT_REQUIREMENTS, requirements),
        (SLOT_SIGNATURE, blob(BLOB_WRAPPER, &cms)),
    ];
    let mut offset = 12 + 8 * blobs.len();
    let mut index = Vec::new();
    for (slot, blob) in &blobs {
        index.extend(be(&[*slot, offset as u32]));
        offset += blob.len();
    }
    let mut signature = be(&[EMBEDDED_SIGNATURE, offset as u32, blobs.len() as u32]);
    signature.extend(index);
    for (_, blob) in blobs {
        signature.extend(blob);
    }
    anyhow::ensure!(
        signature.len() <= room,
        "the signature is {} bytes, more than the {room} left for it",
        signature.len()
    );
    signature.resize(room, 0);
    Ok(signature)
}

fn code_directory_size(code_size: usize, identifier: &str, team: Option<&str>) -> usize {
    let slots = SPECIAL_SLOTS + code_size.div_ceil(PAGE_SIZE);
    let team = team.map_or(0, |team| team.len() + 1);
    CODE_DIRECTORY_HEADER + identifier.len() + 1 + team + slots * HASH_SIZE
}

/// The code directory of `file`: its identifier and its team, if any, the requirements' hash,
/// and each page's.
fn code_directory(
    file: &[u8],
    text_end: usize,
    identifier: &str,
    team: Option<&str>,
    requirements: &[u8],
) -> Vec<u8> {
    let identifier_at = CODE_DIRECTORY_HEADER;
    let team_at = identifier_at + identifier.len() + 1;
    let team_size = team.map_or(0, |team| team.len() + 1);
    let hashes_at = team_at + team_size + SPECIAL_SLOTS * HASH_SIZE;
    let pages = file.len().div_ceil(PAGE_SIZE);
    let size = code_directory_size(file.len(), identifier, team);
    let mut directory = be(&[
        CODE_DIRECTORY,
        size as u32,
        VERSION,
        0,
        hashes_at as u32,
        identifier_at as u32,
        SPECIAL_SLOTS as u32,
        pages as u32,
        file.len() as u32,
    ]);
    directory.extend([HASH_SIZE as u8, SHA256, 0, PAGE_SHIFT]);
    // No scatter, the team's offset, and no 64-bit code limit.
    let team_offset = if team.is_some() { team_at as u32 } else { 0 };
    directory.extend(be(&[0, 0, team_offset, 0]));
    directory.extend(0u64.to_be_bytes());
    // The executable segment: `__TEXT`, from the file's start, with no flags.
    directory.extend(0u64.to_be_bytes());
    directory.extend((text_end as u64).to_be_bytes());
    directory.extend(0u64.to_be_bytes());
    directory.extend(identifier.as_bytes());
    directory.push(0);
    if let Some(team) = team {
        directory.extend(team.as_bytes());
        directory.push(0);
    }
    // Slot 2, the requirements, then slot 1, the absent Info.plist, before the pages.
    directory.extend(Sha256::digest(requirements));
    directory.extend([0; HASH_SIZE]);
    for page in file.chunks(PAGE_SIZE) {
        directory.extend(Sha256::digest(page));
    }
    directory
}

/// The requirements: the designated one, `codesign`'s for a developer's code: `identifier "…"
/// and anchor apple generic and certificate leaf[subject.CN] = "…" and certificate
/// 1[field.1.2.840.113635.100.6.2.1] exists`, the last naming Apple's developer intermediates.
fn requirements(identifier: &str, common_name: &str) -> Vec<u8> {
    const OP_IDENT: u32 = 2;
    const OP_AND: u32 = 6;
    const OP_CERT_FIELD: u32 = 11;
    const OP_CERT_GENERIC: u32 = 14;
    const OP_APPLE_GENERIC_ANCHOR: u32 = 15;
    const MATCH_EXISTS: u32 = 0;
    const MATCH_EQUAL: u32 = 1;
    const LEAF: u32 = 0;
    const INTERMEDIATE: u32 = 1;
    /// 1.2.840.113635.100.6.2.1, in DER without its tag and length.
    const DEVELOPER_INTERMEDIATE: &[u8] =
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x63, 0x64, 0x06, 0x02, 0x01];
    let mut expression = be(&[OP_AND, OP_IDENT]);
    expression.extend(data(identifier.as_bytes()));
    expression.extend(be(&[
        OP_AND,
        OP_APPLE_GENERIC_ANCHOR,
        OP_AND,
        OP_CERT_FIELD,
        LEAF,
    ]));
    expression.extend(data(b"subject.CN"));
    expression.extend(be(&[MATCH_EQUAL]));
    expression.extend(data(common_name.as_bytes()));
    expression.extend(be(&[OP_CERT_GENERIC, INTERMEDIATE]));
    expression.extend(data(DEVELOPER_INTERMEDIATE));
    expression.extend(be(&[MATCH_EXISTS]));
    // An expression's form.
    let requirement = blob(REQUIREMENT, &[be(&[1]), expression].concat());
    let mut requirements = be(&[REQUIREMENTS, (12 + 8 + requirement.len()) as u32, 1]);
    requirements.extend(be(&[DESIGNATED, 20]));
    requirements.extend(requirement);
    requirements
}

/// `bytes` as a requirement's data: their length, then them, padded to 4 bytes.
fn data(bytes: &[u8]) -> Vec<u8> {
    let mut data = be(&[bytes.len() as u32]);
    data.extend_from_slice(bytes);
    data.resize(4 + bytes.len().next_multiple_of(4), 0);
    data
}

/// A blob of `magic` around `content`.
fn blob(magic: u32, content: &[u8]) -> Vec<u8> {
    let mut blob = be(&[magic, (8 + content.len()) as u32]);
    blob.extend_from_slice(content);
    blob
}

fn be(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The requirements `codesign` and apple-codesign write for the library Hummingbird's code was
    /// signed in on an iPad, which iOS accepted.
    const ACCEPTED: &str = "fade0c01000000c4000000010000000300000014fade0c00000000b0000000010000000600000002000000226465762e77616f732e636f64652e6465762e77616f732e68756d6d696e67626972640000000000060000000f000000060000000b000000000000000a7375626a6563742e434e0000000000010000002c6950686f6e6520446576656c6f7065723a207875747940637573742e61707020284a35594857504a35374b290000000e000000010000000a2a864886f76364060201000000000000";

    #[test]
    fn the_code_directory_names_the_team_after_the_identifier_where_it_has_one() {
        let directory = code_directory(&[0; 100], 16384, "dev.waos.app", Some("K35WX5NA47"), &[]);

        let team_offset = u32::from_be_bytes(directory[48..52].try_into().unwrap()) as usize;
        assert_eq!(&directory[team_offset..team_offset + 11], b"K35WX5NA47\0");
        assert_eq!(&directory[88..101], b"dev.waos.app\0");
    }

    #[test]
    fn the_designated_requirement_is_the_one_ios_accepted() {
        let requirements = requirements(
            "dev.waos.code.dev.waos.hummingbird",
            "iPhone Developer: xuty@cust.app (J5YHWPJ57K)",
        );

        let hex: String = requirements
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, ACCEPTED);
    }
}
