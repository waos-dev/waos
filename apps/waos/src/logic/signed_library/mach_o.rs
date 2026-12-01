//! The library apps' code is wrapped in: a Mach-O dylib for arm64 whose one section,
//! `__TEXT,__waos_code`, is the code wasmtime compiled, at a 16 KiB page, so the system maps it
//! executable where it loads the library. It has no symbols and no initializers; it links
//! libSystem, as every library must, and nothing else. Its `__LINKEDIT` ends with room for the
//! code signature, which `code_signature` writes there.
//!
//! The invariant: the file's bytes before the signature's offset are final once laid out, since
//! the signature hashes them.

use std::ops::Range;

/// The size of a page of code in a library on arm64, to which its code is aligned.
pub(super) const PAGE: usize = 16 << 10;

/// The segment and section that hold the code.
const SEGMENT: &[u8] = b"__TEXT";
const SECTION: &[u8] = b"__waos_code";

/// The system the library is for, which its build version names: the one it is made on, iOS,
/// or macOS for the tests.
const PLATFORM: u32 = if cfg!(target_os = "ios") { 2 } else { 1 };

/// The version of the system the library asks for at least, and was built for: iOS and macOS 14.
const MINIMUM_VERSION: u32 = 14 << 16;

const MH_MAGIC_64: u32 = 0xfeed_facf;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const MH_DYLIB: u32 = 6;
/// No undefined symbols, linked by dyld, two-level names, and no libraries re-exported.
const FLAGS: u32 = 0x1 | 0x4 | 0x80 | 0x0010_0000;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xb;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_ID_DYLIB: u32 = 0xd;
const LC_UUID: u32 = 0x1b;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_BUILD_VERSION: u32 = 0x32;
const READ_EXECUTE: u32 = 0x1 | 0x4;
const READ: u32 = 0x1;
/// The empty string table `LC_SYMTAB` points at, as a linker leaves one.
const STRINGS: usize = 8;

/// A library laid out: its bytes up to its signature, and where the signature goes.
pub(super) struct Library {
    /// The file's bytes before the signature, final.
    pub(super) unsigned: Vec<u8>,
    /// Where the `__TEXT` segment ends, the code the system may execute.
    pub(super) text_end: usize,
}

/// Where the signature of a library of `code_size` bytes of code goes: after its `__TEXT` and its
/// string table, the end of the bytes it signs.
pub(super) fn signature_offset(code_size: usize) -> usize {
    (text_end(code_size) + STRINGS).next_multiple_of(16)
}

fn text_end(code_size: usize) -> usize {
    PAGE + code_size.max(1).div_ceil(PAGE) * PAGE
}

/// `code` laid out as a library named `install_name`, its UUID `uuid`, with `signature_size`
/// bytes of room for its signature at the end.
pub(super) fn library(
    code: &[u8],
    install_name: &str,
    uuid: [u8; 16],
    signature_size: usize,
) -> Library {
    let text_end = text_end(code.len());
    let linkedit = text_end;
    let signature_at = signature_offset(code.len());
    let linkedit_size = signature_at + signature_size - linkedit;
    let commands = [
        text_segment(code.len(), text_end),
        segment(b"__LINKEDIT", linkedit, linkedit_size, READ),
        dylib_command(LC_ID_DYLIB, install_name),
        dylib_command(LC_LOAD_DYLIB, "/usr/lib/libSystem.B.dylib"),
        words(&[
            LC_BUILD_VERSION,
            24,
            PLATFORM,
            MINIMUM_VERSION,
            MINIMUM_VERSION,
            0,
        ]),
        [words(&[LC_UUID, 24]), uuid.to_vec()].concat(),
        words(&[
            LC_SYMTAB,
            24,
            linkedit as u32,
            0,
            linkedit as u32,
            STRINGS as u32,
        ]),
        [words(&[LC_DYSYMTAB, 80]), vec![0; 72]].concat(),
        words(&[
            LC_CODE_SIGNATURE,
            16,
            signature_at as u32,
            signature_size as u32,
        ]),
    ];
    let commands_size: usize = commands.iter().map(Vec::len).sum();
    let mut unsigned = words(&[
        MH_MAGIC_64,
        CPU_TYPE_ARM64,
        0,
        MH_DYLIB,
        commands.len() as u32,
        commands_size as u32,
        FLAGS,
        0,
    ]);
    unsigned.extend(commands.concat());
    unsigned.resize(PAGE, 0);
    unsigned.extend_from_slice(code);
    unsigned.resize(signature_at, 0);
    Library { unsigned, text_end }
}

/// The code in `library`, a library [`library`] laid out; none where it is no such library.
pub(super) fn code_in(library: &[u8]) -> Option<&[u8]> {
    let mut code = None;
    for (command, at) in commands(library)? {
        if command == LC_SEGMENT_64 && library.get(at + 8..at + 8 + SEGMENT.len())? == SEGMENT {
            let section = at + 72;
            if word(library, at + 64)? == 1
                && library.get(section..section + SECTION.len())? == SECTION
            {
                let size =
                    u64::from_le_bytes(library.get(section + 40..section + 48)?.try_into().ok()?);
                let offset = word(library, section + 48)? as usize;
                code = Some(library.get(offset..offset + size as usize)?);
            }
        }
    }
    code
}

/// Where the signature of the library whose first bytes are `header` is in it; none where the
/// header is no library's or names no signature.
pub(super) fn signature_in(header: &[u8]) -> Option<Range<usize>> {
    let (_, at) = commands(header)?.find(|(command, _)| *command == LC_CODE_SIGNATURE)?;
    let (offset, size) = (
        word(header, at + 8)? as usize,
        word(header, at + 12)? as usize,
    );
    Some(offset..offset + size)
}

/// Each load command of the Mach-O whose first bytes are `header`, and where it is.
fn commands(header: &[u8]) -> Option<impl Iterator<Item = (u32, usize)> + '_> {
    if word(header, 0)? != MH_MAGIC_64 {
        return None;
    }
    let count = word(header, 16)?;
    let mut at = 32;
    Some((0..count).map_while(move |_| {
        let command = (word(header, at)?, at);
        at += word(header, at + 4)? as usize;
        Some(command)
    }))
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// `__TEXT`, from the file's start to `end`, with the code's section at the first page after the
/// header.
fn text_segment(code_size: usize, end: usize) -> Vec<u8> {
    let mut command = segment(SEGMENT, 0, end, READ_EXECUTE);
    command[4..8].copy_from_slice(&(72u32 + 80).to_le_bytes());
    command[64..68].copy_from_slice(&1u32.to_le_bytes());
    command.extend(name16(SECTION));
    command.extend(name16(SEGMENT));
    command.extend((PAGE as u64).to_le_bytes());
    command.extend((code_size as u64).to_le_bytes());
    // Its offset, its alignment (2^14), and no relocations, flags or reserved words.
    command.extend(words(&[PAGE as u32, 14, 0, 0, 0, 0, 0, 0]));
    command
}

/// A segment named `name` at `offset` in the file and in memory, `size` bytes, with `protection`.
fn segment(name: &[u8], offset: usize, size: usize, protection: u32) -> Vec<u8> {
    let mut command = words(&[LC_SEGMENT_64, 72]);
    command.extend(name16(name));
    let memory_size = size.next_multiple_of(PAGE);
    for value in [offset, memory_size, offset, size] {
        command.extend((value as u64).to_le_bytes());
    }
    command.extend(words(&[protection, protection, 0, 0]));
    command
}

/// A command naming the library `name`, its own or one it links.
fn dylib_command(command: u32, name: &str) -> Vec<u8> {
    let size = (24 + name.len() + 1).next_multiple_of(8);
    let mut bytes = words(&[command, size as u32, 24, 2, 0x0001_0000, 0x0001_0000]);
    bytes.extend_from_slice(name.as_bytes());
    bytes.resize(size, 0);
    bytes
}

fn name16(name: &[u8]) -> [u8; 16] {
    let mut padded = [0; 16];
    padded[..name.len()].copy_from_slice(name);
    padded
}

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_found_again_at_its_page() {
        let code: Vec<u8> = (0..40_000u32).map(|i| i as u8).collect();
        let library = library(&code, "@rpath/app.dylib", [7; 16], 4096);

        let found = code_in(&library.unsigned).unwrap();
        let signature = signature_in(&library.unsigned[..PAGE]).unwrap();

        assert_eq!(found, &code[..]);
        assert_eq!(
            found.as_ptr() as usize - library.unsigned.as_ptr() as usize,
            PAGE
        );
        assert_eq!(
            signature,
            library.unsigned.len()..library.unsigned.len() + 4096
        );
    }
}
