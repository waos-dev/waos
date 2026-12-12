//! Physical iOS on-device `.dylib` dynamic signing and loading (`SignedCodeLoader`).
//!
//! Wraps Wasmtime's precompiled AArch64 bytes in a 16 KiB-aligned Mach-O `.dylib`, signs it on
//! device with the user's Apple signing `.p12` certificate (imported from SideStore / AltStore),
//! verifies it via `F_ADDFILESIGS_RETURN` + `F_CHECK_LV`, and `dlopen`s it so dyld maps
//! `__TEXT,__waos_code` read-only and executable without JIT or a debugger.
//!
//! Credentials live strictly under `<HOME>/Library/Application Support/WaOS/signing/` (never in
//! user-visible `Documents/`), and compiled `.dylib`s live under
//! `<HOME>/Library/Caches/WaOS/signed-code/`.

// FFI into `fcntl(F_ADDFILESIGS_RETURN/F_CHECK_LV)`, `dlopen`, and dyld image inspection.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use apple_codesign::{AppleCertificate as _, MachOSigner, SettingsScope, SigningSettings};
use objc2_foundation::NSBundle;
use sha2::{Digest, Sha256};
use waos_boot::SignedCodeLoader;

use crate::logic::ios_signing::{
    SigningCertInfo, SigningStatus, find_lc_code_signature, wrap_macho_arm64_dylib,
};
use crate::os::NativeSigningController;

const FALLBACK_BUNDLE_ID: &str = "dev.waos.app";
const MAX_SIGNED_CACHE_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB

mod p12 {
    //! Parses both modern OpenSSL 3 `.p12` files (PBES2 + AES-256-CBC + PBKDF2-HMAC-SHA256),
    //! which `apple-codesign`'s legacy `p12` parser cannot read, and legacy `.p12` files.

    use apple_codesign::cryptography::InMemoryPrivateKey;
    use der::Decode;
    use der::asn1::OctetString;
    use x509_certificate::CapturedX509Certificate;

    const ID_DATA: &str = "1.2.840.113549.1.7.1";
    const ID_ENCRYPTED_DATA: &str = "1.2.840.113549.1.7.6";

    pub fn parse(
        data: &[u8],
        password: &str,
    ) -> Result<(CapturedX509Certificate, InMemoryPrivateKey), String> {
        parse_pbes2(data, password).or_else(|modern| {
            apple_codesign::cryptography::parse_pfx_data(data, password)
                .map_err(|legacy| format!("PBES2 failed ({modern}); legacy failed ({legacy})"))
        })
    }

    fn parse_pbes2(
        data: &[u8],
        password: &str,
    ) -> Result<(CapturedX509Certificate, InMemoryPrivateKey), String> {
        let pfx = pkcs12::pfx::Pfx::from_der(data).map_err(|e| format!("pfx: {e}"))?;
        let auth_safe = octets_of(&pfx.auth_safe)?;
        let infos: Vec<cms::content_info::ContentInfo> =
            Vec::from_der(&auth_safe).map_err(|e| format!("authenticated safe: {e}"))?;
        let mut certificate = None;
        let mut key = None;
        for info in &infos {
            let contents = match info.content_type.to_string().as_str() {
                ID_DATA => octets_of(info)?,
                ID_ENCRYPTED_DATA => {
                    let encrypted: cms::encrypted_data::EncryptedData = info
                        .content
                        .decode_as()
                        .map_err(|e| format!("encrypted data: {e}"))?;
                    let algorithm =
                        der::Encode::to_der(&encrypted.enc_content_info.content_enc_alg)
                            .map_err(|e| e.to_string())?;
                    let scheme = pkcs5::EncryptionScheme::try_from(algorithm.as_slice())
                        .map_err(|e| format!("scheme: {e}"))?;
                    let ciphertext = encrypted
                        .enc_content_info
                        .encrypted_content
                        .ok_or("no encrypted content")?;
                    scheme
                        .decrypt(password.as_bytes(), ciphertext.as_bytes())
                        .map_err(|e| format!("decrypt: {e}"))?
                }
                other => return Err(format!("unsupported PKCS#12 content type {other}")),
            };
            let bags: pkcs12::safe_bag::SafeContents =
                Vec::from_der(&contents).map_err(|e| format!("safe contents: {e}"))?;
            for bag in bags {
                let value = explicit_inner(&bag.bag_value)?;
                if bag.bag_id == pkcs12::PKCS_12_CERT_BAG_OID {
                    let cert: pkcs12::cert_type::CertBag =
                        pkcs12::cert_type::CertBag::from_der(&value)
                            .map_err(|e| format!("cert bag: {e}"))?;
                    if certificate.is_none() {
                        certificate = Some(
                            CapturedX509Certificate::from_der(cert.cert_value.as_bytes().to_vec())
                                .map_err(|e| format!("certificate: {e}"))?,
                        );
                    }
                } else if bag.bag_id == pkcs12::PKCS_12_PKCS8_KEY_BAG_OID {
                    let encrypted = pkcs8::EncryptedPrivateKeyInfo::from_der(&value)
                        .map_err(|e| format!("key: {e}"))?;
                    let document = encrypted
                        .decrypt(password.as_bytes())
                        .map_err(|e| format!("key decrypt: {e}"))?;
                    key = Some(
                        InMemoryPrivateKey::from_pkcs8_der(document.as_bytes())
                            .map_err(|e| format!("pkcs8: {e}"))?,
                    );
                }
            }
        }
        Ok((
            certificate.ok_or("PKCS#12 contains no certificate")?,
            key.ok_or("PKCS#12 contains no private key")?,
        ))
    }

    fn octets_of(info: &cms::content_info::ContentInfo) -> Result<Vec<u8>, String> {
        let octets: OctetString = info
            .content
            .decode_as()
            .map_err(|e| format!("octet string: {e}"))?;
        Ok(octets.into_bytes())
    }

    fn explicit_inner(value: &[u8]) -> Result<Vec<u8>, String> {
        if value.first() == Some(&0xa0) {
            let any = der::asn1::AnyRef::from_der(value).map_err(|e| e.to_string())?;
            return Ok(any.value().to_vec());
        }
        Ok(value.to_vec())
    }
}

struct StoredCredentials {
    p12_bytes: Vec<u8>,
    password: String,
    info: SigningCertInfo,
}

struct CertState {
    status: SigningStatus,
    credentials: Option<StoredCredentials>,
}

/// Manages the user's on-device iOS signing certificate and signed `.dylib` cache.
pub(crate) struct IosSignedCodeLoader {
    creds_dir: PathBuf,
    cache_dir: PathBuf,
    state: RwLock<CertState>,
    compile_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    loaded: Mutex<HashMap<PathBuf, &'static [u8]>>,
}

impl IosSignedCodeLoader {
    pub(crate) fn new() -> Arc<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let creds_dir = home.join("Library/Application Support/WaOS/signing");
        let cache_dir = home.join("Library/Caches/WaOS/signed-code");
        let initial = load_existing_credentials(&creds_dir);
        Arc::new(Self {
            creds_dir,
            cache_dir,
            state: RwLock::new(initial),
            compile_locks: Mutex::new(HashMap::new()),
            loaded: Mutex::new(HashMap::new()),
        })
    }

    fn lock_for(&self, key: &str) -> Arc<Mutex<()>> {
        let mut locks = self.compile_locks.lock().unwrap_or_else(|p| p.into_inner());
        locks
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn snapshot_credentials(&self) -> Result<(Vec<u8>, String, u64), String> {
        let state = self.state.read().unwrap_or_else(|p| p.into_inner());
        let Some(creds) = &state.credentials else {
            return Err("no iOS signing certificate configured".to_owned());
        };
        Ok((
            creds.p12_bytes.clone(),
            creds.password.clone(),
            creds.info.fingerprint,
        ))
    }

    fn prune_stale_dylibs(&self, keep_suffix: Option<&str>, keep_path: Option<&Path>) {
        let Ok(entries) = fs::read_dir(&self.cache_dir) else {
            return;
        };
        let mapped: Vec<PathBuf> = self
            .loaded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .cloned()
            .collect();

        let mut kept: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        let mut total_bytes = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("dylib") {
                continue;
            }
            if mapped.iter().any(|p| p == &path) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(suffix) = keep_suffix
                && !name.ends_with(suffix)
            {
                let _ = fs::remove_file(&path);
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                let len = meta.len();
                let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                total_bytes = total_bytes.saturating_add(len);
                if keep_path != Some(path.as_path()) {
                    kept.push((path, len, modified));
                }
            }
        }
        if total_bytes <= MAX_SIGNED_CACHE_BYTES {
            return;
        }
        kept.sort_by_key(|(_, _, modified)| *modified);
        for (path, len, _) in kept {
            if total_bytes <= MAX_SIGNED_CACHE_BYTES {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
            }
        }
    }
}

impl NativeSigningController for IosSignedCodeLoader {
    fn status(&self) -> SigningStatus {
        self.state
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .status
            .clone()
    }

    fn install_certificate(
        &self,
        p12_bytes: &[u8],
        password: &str,
    ) -> Result<SigningCertInfo, String> {
        let info = validate_p12(p12_bytes, password)?;
        fs::create_dir_all(&self.creds_dir)
            .map_err(|e| format!("failed to create signing directory: {e}"))?;
        let p12_path = self.creds_dir.join("certificate.p12");
        let pwd_path = self.creds_dir.join("certificate.password");
        write_private_atomic(&p12_path, p12_bytes)?;
        write_private_atomic(&pwd_path, password.as_bytes())?;

        let suffix = format!("-{:016x}.dylib", info.fingerprint);
        {
            let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
            state.status = SigningStatus::Ready(info.clone());
            state.credentials = Some(StoredCredentials {
                p12_bytes: p12_bytes.to_vec(),
                password: password.to_owned(),
                info: info.clone(),
            });
        }
        self.prune_stale_dylibs(Some(&suffix), None);
        tracing::info!(
            subject = %info.subject,
            team_id = ?info.team_id,
            "installed iOS signing certificate for native execution"
        );
        Ok(info)
    }

    fn remove_certificate(&self) -> Result<(), String> {
        let _ = fs::remove_file(self.creds_dir.join("certificate.p12"));
        let _ = fs::remove_file(self.creds_dir.join("certificate.password"));
        {
            let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
            state.status = SigningStatus::NotConfigured;
            state.credentials = None;
        }
        self.prune_stale_dylibs(Some("__none__"), None);
        tracing::info!("removed iOS signing certificate");
        Ok(())
    }

    fn code_loader(self: Arc<Self>) -> Arc<dyn SignedCodeLoader> {
        self
    }
}

impl SignedCodeLoader for IosSignedCodeLoader {
    fn availability_tag(&self) -> u64 {
        let state = self.state.read().unwrap_or_else(|p| p.into_inner());
        state
            .credentials
            .as_ref()
            .map_or(0, |creds| creds.info.fingerprint)
    }

    fn load_or_sign(
        &self,
        engine_key: &str,
        content_key: &str,
        compile: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<&'static [u8], String> {
        let (p12_bytes, password, cert_fp) = self.snapshot_credentials()?;
        let cache_key = format!("{engine_key}{content_key}-{cert_fp:016x}");
        let lock = self.lock_for(&cache_key);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());

        let dylib_path = self.cache_dir.join(format!("{cache_key}.dylib"));

        // Fast path 1: already dlopen'd in this process.
        if let Some(&slice) = self
            .loaded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&dylib_path)
        {
            return Ok(slice);
        }

        // Fast path 2: signed dylib already cached on disk.
        if dylib_path.is_file() {
            match verify_and_open(&dylib_path) {
                Ok(slice) => {
                    self.loaded
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(dylib_path, slice);
                    return Ok(slice);
                }
                Err(err) => {
                    tracing::warn!(
                        path = %dylib_path.display(),
                        "cached signed dylib failed validation, re-signing: {err}"
                    );
                    let _ = fs::remove_file(&dylib_path);
                }
            }
        }

        // Cold path: compile -> wrap Mach-O -> sign -> write atomically -> verify -> dlopen.
        let started = Instant::now();
        let compiled = compile()?;
        let compile_elapsed = started.elapsed();

        let uuid_digest = Sha256::digest(cache_key.as_bytes());
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&uuid_digest[..16]);
        let install_name = format!("@rpath/{content_key}.dylib");
        let wrapped = wrap_macho_arm64_dylib(&compiled, &install_name, &uuid);
        let bundle_id = host_bundle_identifier();
        let signed = sign_macho(&wrapped, &bundle_id, &p12_bytes, &password)?;
        let sign_elapsed = started.elapsed().saturating_sub(compile_elapsed);

        fs::create_dir_all(&self.cache_dir)
            .map_err(|e| format!("failed to create signed-code cache dir: {e}"))?;
        write_atomic(&dylib_path, &signed)?;

        let slice = verify_and_open(&dylib_path)?;
        let total_elapsed = started.elapsed();
        tracing::info!(
            content_key,
            compiled_bytes = compiled.len(),
            signed_bytes = signed.len(),
            ?compile_elapsed,
            ?sign_elapsed,
            ?total_elapsed,
            "compiled, signed, and loaded native iOS dylib"
        );

        self.loaded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(dylib_path.clone(), slice);
        let suffix = format!("-{cert_fp:016x}.dylib");
        self.prune_stale_dylibs(Some(&suffix), Some(&dylib_path));
        Ok(slice)
    }
}

fn load_existing_credentials(creds_dir: &Path) -> CertState {
    let p12_path = creds_dir.join("certificate.p12");
    let pwd_path = creds_dir.join("certificate.password");
    if !p12_path.is_file() {
        return CertState {
            status: SigningStatus::NotConfigured,
            credentials: None,
        };
    }
    let result = (|| -> Result<StoredCredentials, String> {
        let p12_bytes =
            fs::read(&p12_path).map_err(|e| format!("failed to read saved certificate: {e}"))?;
        let password = fs::read_to_string(&pwd_path).unwrap_or_default();
        let info = validate_p12(&p12_bytes, &password)?;
        Ok(StoredCredentials {
            p12_bytes,
            password,
            info,
        })
    })();
    match result {
        Ok(creds) => {
            tracing::info!(
                subject = %creds.info.subject,
                team_id = ?creds.info.team_id,
                "loaded saved iOS signing certificate"
            );
            CertState {
                status: SigningStatus::Ready(creds.info.clone()),
                credentials: Some(creds),
            }
        }
        Err(err) => {
            tracing::warn!("saved iOS signing certificate could not be loaded: {err}");
            CertState {
                status: SigningStatus::Error(err),
                credentials: None,
            }
        }
    }
}

fn validate_p12(p12_bytes: &[u8], password: &str) -> Result<SigningCertInfo, String> {
    let (certificate, _key) = p12::parse(p12_bytes, password)?;
    let subject = certificate
        .subject_common_name()
        .unwrap_or_else(|| "Apple Signing Certificate".to_owned());
    let team_id = certificate.apple_team_id();
    let digest = Sha256::digest(p12_bytes);
    let mut fp = u64::from_le_bytes(digest[..8].try_into().unwrap_or([0; 8]));
    if fp == 0 {
        fp = 1;
    }
    Ok(SigningCertInfo {
        subject,
        team_id,
        fingerprint: fp,
    })
}

fn host_bundle_identifier() -> String {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| FALLBACK_BUNDLE_ID.to_owned())
}

fn sign_macho(
    dylib: &[u8],
    identifier: &str,
    p12_bytes: &[u8],
    password: &str,
) -> Result<Vec<u8>, String> {
    let (certificate, key) = p12::parse(p12_bytes, password)?;
    let signer = MachOSigner::new(dylib).map_err(|e| format!("MachOSigner::new: {e}"))?;
    let mut settings = SigningSettings::default();
    settings.set_binary_identifier(SettingsScope::Main, identifier);
    settings.set_signing_key(&key, certificate);
    settings.chain_apple_certificates();
    let _team = settings.set_team_id_from_signing_certificate();
    let mut out = Vec::with_capacity(dylib.len() + 32 * 1024);
    signer
        .write_signed_binary(&settings, &mut out)
        .map_err(|e| format!("write_signed_binary: {e}"))?;
    Ok(out)
}

fn write_atomic(target: &Path, contents: &[u8]) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut partial = target.as_os_str().to_owned();
    partial.push(format!(".{}-{seq}.partial", std::process::id()));
    let partial = PathBuf::from(partial);
    let result = (|| -> std::io::Result<()> {
        let mut file = File::create(&partial)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&partial, target)
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&partial);
        return Err(format!("failed to write {}: {err}", target.display()));
    }
    Ok(())
}

fn write_private_atomic(target: &Path, contents: &[u8]) -> Result<(), String> {
    write_atomic(target, contents)?;
    let _ = fs::set_permissions(target, fs::Permissions::from_mode(0o600));
    Ok(())
}

unsafe extern "C" {
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(index: u32) -> *const c_char;
    fn _dyld_get_image_header(index: u32) -> *const c_void;
    fn getsectiondata(
        header: *const c_void,
        segment: *const c_char,
        section: *const c_char,
        size: *mut usize,
    ) -> *const u8;
}

#[repr(C)]
struct FSignatures {
    file_start: libc::off_t,
    blob_start: *mut c_void,
    blob_size: libc::size_t,
    fsignatures_size: libc::size_t,
    cdhash: [u8; 20],
    hash_type: libc::c_int,
}

#[repr(C)]
struct FCheckLv {
    file_start: libc::off_t,
    error_message_size: libc::size_t,
    error_message: *mut c_void,
}

fn verify_and_open(path: &Path) -> Result<&'static [u8], String> {
    verify_code_signature(path)?;
    dlopen_code_section(path)
}

/// Registers the Mach-O code signature blob with the kernel (`F_ADDFILESIGS_RETURN`) and verifies
/// it passes Library Validation (`F_CHECK_LV`) before calling `dlopen`.
fn verify_code_signature(path: &Path) -> Result<(), String> {
    let data = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let (offset, size) =
        find_lc_code_signature(&data).ok_or_else(|| "dylib has no LC_CODE_SIGNATURE".to_owned())?;
    let c_path =
        CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| format!("path: {e}"))?;
    // SAFETY: NUL-terminated path opened read-only.
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY) };
    if fd < 0 {
        return Err(format!("open: {}", std::io::Error::last_os_error()));
    }
    let mut signatures = FSignatures {
        file_start: 0,
        blob_start: offset as usize as *mut c_void,
        blob_size: size as usize,
        fsignatures_size: 0,
        cdhash: [0; 20],
        hash_type: 0,
    };
    // SAFETY: open fd with matching `F_ADDFILESIGS_RETURN` (97) struct layout.
    let added = unsafe { libc::fcntl(fd, 97, &mut signatures) };
    if added == -1 {
        let err = std::io::Error::last_os_error();
        // SAFETY: valid open fd.
        unsafe { libc::close(fd) };
        return Err(format!("F_ADDFILESIGS_RETURN failed: {err}"));
    }
    let mut message = [0u8; 1024];
    let mut check = FCheckLv {
        file_start: 0,
        error_message_size: message.len(),
        error_message: message.as_mut_ptr().cast(),
    };
    // SAFETY: open fd with matching `F_CHECK_LV` (98) struct layout.
    let checked = unsafe { libc::fcntl(fd, 98, &mut check) };
    let err = std::io::Error::last_os_error();
    // SAFETY: valid open fd.
    unsafe { libc::close(fd) };
    if checked == -1 {
        let detail = CStr::from_bytes_until_nul(&message)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(format!("F_CHECK_LV failed: {err} ({detail})"));
    }
    Ok(())
}

/// `dlopen`s `path` for the lifetime of the process (never `dlclose`d) and returns its
/// `__TEXT,__waos_code` section slice.
fn dlopen_code_section(path: &Path) -> Result<&'static [u8], String> {
    let c_path =
        CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| format!("path: {e}"))?;
    // SAFETY: NUL-terminated path to a validated Mach-O dylib with no initializers.
    let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        // SAFETY: `dlerror` returns a NUL-terminated error string after a failure.
        let detail = unsafe {
            let ptr = libc::dlerror();
            if ptr.is_null() {
                "unknown dlopen error".to_owned()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        return Err(format!("dlopen failed: {detail}"));
    }
    let wanted = fs::canonicalize(path).map_err(|e| format!("canonicalize: {e}"))?;
    // SAFETY: dyld image inspection APIs on loaded images.
    let count = unsafe { _dyld_image_count() };
    for index in 0..count {
        // SAFETY: `index < count`.
        let name_ptr = unsafe { _dyld_get_image_name(index) };
        if name_ptr.is_null() {
            continue;
        }
        // SAFETY: non-null NUL-terminated C string from dyld.
        let name = unsafe { CStr::from_ptr(name_ptr) };
        let candidate = PathBuf::from(name.to_string_lossy().into_owned());
        if fs::canonicalize(&candidate).ok().as_ref() != Some(&wanted) {
            continue;
        }
        let mut size = 0usize;
        // SAFETY: valid dyld header pointer and NUL-terminated segment/section names.
        let start = unsafe {
            getsectiondata(
                _dyld_get_image_header(index),
                c"__TEXT".as_ptr(),
                c"__waos_code".as_ptr(),
                &mut size,
            )
        };
        if start.is_null() || size == 0 {
            return Err("dlopen'd dylib missing __TEXT,__waos_code section".to_owned());
        }
        // SAFETY: `__TEXT,__waos_code` stays mapped `r-x` for the lifetime of the process since
        // the dylib handle is intentionally never closed.
        return Ok(unsafe { std::slice::from_raw_parts(start, size) });
    }
    Err("dlopen'd dylib not found in dyld image list".to_owned())
}
