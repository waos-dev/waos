//! Pure logic for iOS on-device signed `.dylib` native code execution:
//! - SideStore / AltStore `waos://certificate` callback URL parsing
//! - Minimal 16 KiB-aligned arm64 Mach-O `.dylib` construction (`__TEXT,__waos_code`)
//! - `LC_CODE_SIGNATURE` load-command locator
//! - View-model types for the iOS Native Execution status sheet

/// SideStore / AltStore URL that asks the user to export their signing certificate back to WaOS.
pub const SIDESTORE_CERT_EXPORT_URL: &str = "altstore-classic://certificate?callback_template=waos%3A%2F%2Fcertificate%3Fcert%3D%24(BASE64_CERT)%26password%3D%24(PASSWORD)";

/// Apple Silicon page size (16 KiB), matching Wasmtime's `SignedCodeMemory` alignment.
pub const ARM64_PAGE_SIZE: usize = 16 << 10;

/// Metadata extracted from a validated Apple `.p12` signing certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigningCertInfo {
    pub subject: String,
    pub team_id: Option<String>,
    /// Non-zero 64-bit fingerprint derived from the certificate bytes; changes on cert rotation.
    pub fingerprint: u64,
}

/// Current state of on-device iOS native code signing.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum SigningStatus {
    /// No signing certificate imported; apps run via the Pulley64 interpreter.
    #[default]
    NotConfigured,
    /// Valid signing certificate loaded; apps compile, sign, and execute natively.
    Ready(SigningCertInfo),
    /// The last certificate import or load failed.
    Error(String),
}

/// View-model driving the iOS Native Execution header indicator and modal sheet.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct IosSigningModel {
    pub status: SigningStatus,
    pub sheet_open: bool,
}

impl IosSigningModel {
    pub fn is_ready(&self) -> bool {
        matches!(self.status, SigningStatus::Ready(_))
    }
}

/// Parsed payload from a `waos://certificate?cert=<base64>&password=<pwd>` callback link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateCallback {
    pub p12_bytes: Vec<u8>,
    pub password: String,
}

/// Parses a `waos://certificate?...` URL returned by SideStore / AltStore.
///
/// Returns `None` when `link` is not a WaOS certificate callback URL, `Some(Ok(...))` when
/// valid, or `Some(Err(...))` when the callback URL is malformed.
pub fn parse_certificate_callback_url(link: &str) -> Option<Result<CertificateCallback, String>> {
    let query = link.strip_prefix("waos://certificate?")?;
    Some(parse_certificate_query(query))
}

fn parse_certificate_query(query: &str) -> Result<CertificateCallback, String> {
    let mut cert_b64: Option<String> = None;
    let mut password: Option<String> = None;
    for pair in query.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            match key {
                "cert" => cert_b64 = Some(percent_decode(value)),
                "password" => password = Some(percent_decode(value)),
                _ => {}
            }
        }
    }
    let cert_b64 = cert_b64.ok_or_else(|| "certificate callback missing `cert`".to_owned())?;
    let password = password.unwrap_or_default();
    let p12_bytes = decode_base64(&cert_b64)
        .map_err(|err| format!("certificate callback `cert` is not valid base64: {err}"))?;
    if p12_bytes.is_empty() {
        return Err("certificate callback contained empty certificate data".to_owned());
    }
    Ok(CertificateCallback {
        p12_bytes,
        password,
    })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 3 <= bytes.len()
            && let Ok(byte) = u8::from_str_radix(&input[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
    let filtered: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if filtered.is_empty() {
        return Ok(Vec::new());
    }
    let (chunks, remainder) = filtered.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err("base64 length is not a multiple of 4");
    }
    let mut out = Vec::with_capacity(chunks.len() * 3);
    let mut saw_pad = false;
    for chunk in chunks {
        if saw_pad {
            return Err("unexpected data after base64 padding");
        }
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (idx, &byte) in chunk.iter().enumerate() {
            if byte == b'=' {
                if idx < 2 {
                    return Err("invalid base64 padding position");
                }
                pad += 1;
                saw_pad = true;
            } else {
                if pad > 0 {
                    return Err("invalid non-padding byte after '='");
                }
                vals[idx] = match byte {
                    b'A'..=b'Z' => byte - b'A',
                    b'a'..=b'z' => byte - b'a' + 26,
                    b'0'..=b'9' => byte - b'0' + 52,
                    b'+' | b'-' => 62,
                    b'/' | b'_' => 63,
                    _ => return Err("invalid base64 character"),
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

/// Wraps precompiled arm64 Wasmtime `.cwasm` bytes into a minimal valid arm64 iOS Mach-O `.dylib`
/// whose `__TEXT,__waos_code` section starts at file offset `16 KiB` (`r-x`).
pub fn wrap_macho_arm64_dylib(code: &[u8], install_name: &str, uuid: &[u8; 16]) -> Vec<u8> {
    let text_size = ARM64_PAGE_SIZE + code.len().max(1).div_ceil(ARM64_PAGE_SIZE) * ARM64_PAGE_SIZE;
    let linkedit = text_size;
    let strings = 8u64;

    let mut commands: Vec<Vec<u8>> = Vec::with_capacity(8);

    // LC_SEGMENT_64 (__TEXT) with one section (__TEXT,__waos_code) at 16 KiB.
    let mut text = Vec::with_capacity(72 + 80);
    put32(&mut text, 0x19); // LC_SEGMENT_64
    put32(&mut text, 72 + 80);
    text.extend_from_slice(&name16(b"__TEXT"));
    for value in [0, text_size as u64, 0, text_size as u64] {
        put64(&mut text, value);
    }
    for value in [5, 5, 1, 0] {
        // maxprot = r-x (5), initprot = r-x (5), nsects = 1, flags = 0
        put32(&mut text, value);
    }
    text.extend_from_slice(&name16(b"__waos_code"));
    text.extend_from_slice(&name16(b"__TEXT"));
    put64(&mut text, ARM64_PAGE_SIZE as u64); // addr
    put64(&mut text, code.len() as u64); // size
    for value in [ARM64_PAGE_SIZE as u32, 14, 0, 0, 0, 0, 0, 0] {
        // offset = 16 KiB, align = 2^14 (16 KiB)
        put32(&mut text, value);
    }
    commands.push(text);

    // LC_SEGMENT_64 (__LINKEDIT)
    let mut linkedit_seg = Vec::with_capacity(72);
    put32(&mut linkedit_seg, 0x19);
    put32(&mut linkedit_seg, 72);
    linkedit_seg.extend_from_slice(&name16(b"__LINKEDIT"));
    for value in [
        linkedit as u64,
        ARM64_PAGE_SIZE as u64,
        linkedit as u64,
        strings,
    ] {
        put64(&mut linkedit_seg, value);
    }
    for value in [1, 1, 0, 0] {
        // maxprot = r-- (1), initprot = r-- (1)
        put32(&mut linkedit_seg, value);
    }
    commands.push(linkedit_seg);

    // LC_ID_DYLIB + LC_LOAD_DYLIB (/usr/lib/libSystem.B.dylib)
    commands.push(dylib_command(0xd, install_name));
    commands.push(dylib_command(0xc, "/usr/lib/libSystem.B.dylib"));

    // LC_BUILD_VERSION (PLATFORM_IOS = 2, minos 14.0, sdk 14.0)
    let mut build = Vec::with_capacity(24);
    for value in [0x32, 24, 2, 0x000E_0000, 0x000E_0000, 0] {
        put32(&mut build, value);
    }
    commands.push(build);

    // LC_UUID
    let mut uuid_cmd = Vec::with_capacity(24);
    put32(&mut uuid_cmd, 0x1b);
    put32(&mut uuid_cmd, 24);
    uuid_cmd.extend_from_slice(uuid);
    commands.push(uuid_cmd);

    // LC_SYMTAB (empty symbol table, 8-byte string table in __LINKEDIT)
    let mut symtab = Vec::with_capacity(24);
    for value in [0x2, 24, linkedit as u32, 0, linkedit as u32, strings as u32] {
        put32(&mut symtab, value);
    }
    commands.push(symtab);

    // LC_DYSYMTAB (all zeroes)
    let mut dysymtab = vec![0u8; 80];
    dysymtab[0..4].copy_from_slice(&0xbu32.to_le_bytes());
    dysymtab[4..8].copy_from_slice(&80u32.to_le_bytes());
    commands.push(dysymtab);

    let sizeofcmds: usize = commands.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(linkedit + strings as usize);
    // mach_header_64: MH_MAGIC_64, CPU_TYPE_ARM64, subtype 0, MH_DYLIB (6),
    // ncmds, sizeofcmds, MH_NOUNDEFS | MH_DYLDLINK | MH_TWOLEVEL | MH_NO_REEXPORTED_DYLIBS
    for value in [
        0xfeed_facf,
        0x0100_000c,
        0,
        6,
        commands.len() as u32,
        sizeofcmds as u32,
        0x1 | 0x4 | 0x80 | 0x0010_0000,
        0,
    ] {
        put32(&mut out, value);
    }
    for command in &commands {
        out.extend_from_slice(command);
    }
    out.resize(ARM64_PAGE_SIZE, 0);
    out.extend_from_slice(code);
    out.resize(linkedit, 0);
    out.extend_from_slice(&[b' ', 0, 0, 0, 0, 0, 0, 0]);
    out
}

/// Finds `(dataoff, datasize)` from `LC_CODE_SIGNATURE` (`0x1d`) in a 64-bit Mach-O binary.
pub fn find_lc_code_signature(data: &[u8]) -> Option<(u32, u32)> {
    let read_u32 = |at: usize| -> Option<u32> {
        let slice = data.get(at..at + 4)?;
        Some(u32::from_le_bytes(slice.try_into().ok()?))
    };
    if read_u32(0)? != 0xfeed_facf {
        return None;
    }
    let ncmds = read_u32(16)?;
    let mut at = 32usize;
    for _ in 0..ncmds {
        let cmd = read_u32(at)?;
        let size = read_u32(at + 4)? as usize;
        if size < 8 {
            return None;
        }
        if cmd == 0x1d {
            return Some((read_u32(at + 8)?, read_u32(at + 12)?));
        }
        at = at.checked_add(size)?;
    }
    None
}

fn name16(name: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let len = name.len().min(16);
    out[..len].copy_from_slice(&name[..len]);
    out
}

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn dylib_command(cmd: u32, name: &str) -> Vec<u8> {
    let size = (24 + name.len() + 1).div_ceil(8) * 8;
    let mut out = Vec::with_capacity(size);
    for value in [cmd, size as u32, 24, 2, 0x0001_0000, 0x0001_0000] {
        put32(&mut out, value);
    }
    out.extend_from_slice(name.as_bytes());
    out.resize(size, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sidestore_certificate_callback_in_any_param_order() {
        // "hello" -> "aGVsbG8="
        let url = "waos://certificate?cert=aGVsbG8%3D&password=p%40ss%201";
        let parsed = parse_certificate_callback_url(url).unwrap().unwrap();
        assert_eq!(parsed.p12_bytes, b"hello");
        assert_eq!(parsed.password, "p@ss 1");

        // Reversed query parameter order works too.
        let url2 = "waos://certificate?password=abc&cert=AQID";
        let parsed2 = parse_certificate_callback_url(url2).unwrap().unwrap();
        assert_eq!(parsed2.p12_bytes, &[1, 2, 3]);
        assert_eq!(parsed2.password, "abc");

        // Non-certificate links return None.
        assert!(parse_certificate_callback_url("https://waos.app").is_none());
        assert!(parse_certificate_callback_url("waos://open?app=zed").is_none());

        // Bad base64 returns Some(Err(_)).
        assert!(
            parse_certificate_callback_url("waos://certificate?cert=!!!&password=x")
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn wrap_macho_arm64_dylib_places_code_at_16kib_page_boundary() {
        let code = vec![0xaa; 5000];
        let uuid = [0x11; 16];
        let macho = wrap_macho_arm64_dylib(&code, "@rpath/test.dylib", &uuid);

        assert_eq!(&macho[0..4], &0xfeed_facfu32.to_le_bytes());
        assert_eq!(&macho[ARM64_PAGE_SIZE..ARM64_PAGE_SIZE + code.len()], &code);
        // __LINKEDIT starts at 2 * 16 KiB and holds the 8-byte string table.
        assert_eq!(macho.len(), 2 * ARM64_PAGE_SIZE + 8);
        // Unsigned binary has no LC_CODE_SIGNATURE yet.
        assert_eq!(find_lc_code_signature(&macho), None);
    }

    #[test]
    fn find_lc_code_signature_reads_offset_and_size() {
        let mut fake = Vec::new();
        // mach_header_64 with 1 load command (LC_CODE_SIGNATURE = 0x1d).
        put32(&mut fake, 0xfeed_facf);
        for _ in 0..3 {
            put32(&mut fake, 0);
        }
        put32(&mut fake, 1); // ncmds
        put32(&mut fake, 16); // sizeofcmds
        put32(&mut fake, 0);
        put32(&mut fake, 0);
        // LC_CODE_SIGNATURE: cmd=0x1d, cmdsize=16, dataoff=0x8000, datasize=0x1234
        put32(&mut fake, 0x1d);
        put32(&mut fake, 16);
        put32(&mut fake, 0x8000);
        put32(&mut fake, 0x1234);

        assert_eq!(find_lc_code_signature(&fake), Some((0x8000, 0x1234)));
    }
}
