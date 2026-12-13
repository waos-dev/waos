//! `.wapk` ZIP package packing, validated installation, bare `.wasm` wrapping, and uninstall.
//!
//! A `.wapk` file is a standard ZIP archive whose root matches an unpacked directory package:
//! `manifest.toml`, `bin/*.wasm`, optional `assets/icon.png`, and any package-private assets
//! mounted read-only at `/fs/pkg` when executed.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::manifest::{
    MANIFEST_FILE, package_file_stem, validate_package_id, validate_relative_path,
};
use crate::{ComponentSpec, PackageError, PackageManifest, Presentation};

/// Canonical file extension for self-contained WaOS app packages.
pub const WAPK_EXTENSION: &str = "wapk";

/// Maximum total unpacked size allowed when installing a `.wapk` archive (512 MiB).
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 4096;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Packs an unpacked package directory (`<src_dir>/manifest.toml` + assets/binaries) into a
/// self-contained `.wapk` ZIP archive at `out_file`.
pub fn pack_directory(src_dir: &Path, out_file: &Path) -> Result<PackageManifest, PackageError> {
    let manifest_path = src_dir.join(MANIFEST_FILE);
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|e| {
        PackageError::InvalidManifest(format!("failed to read {}: {e}", manifest_path.display()))
    })?;
    let manifest = PackageManifest::parse(&manifest_text)?;

    // Verify every declared entry and icon exists before writing the archive.
    for (name, spec) in &manifest.components {
        let entry_path = src_dir.join(&spec.entry);
        if !entry_path.is_file() {
            return Err(PackageError::InvalidManifest(format!(
                "component `{name}` entry `{}` not found in {}",
                spec.entry,
                src_dir.display()
            )));
        }
    }
    if let Some(icon) = &manifest.icon {
        let icon_path = src_dir.join(icon);
        if !icon_path.is_file() {
            return Err(PackageError::InvalidManifest(format!(
                "declared icon `{icon}` not found in {}",
                src_dir.display()
            )));
        }
    }

    let mut files = Vec::new();
    collect_files_sorted(src_dir, src_dir, &mut files)?;

    if let Some(parent) = out_file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| PackageError::Io(e.to_string()))?;
    }

    let tmp_out = out_file.with_extension(format!(
        "{WAPK_EXTENSION}.tmp.{}",
        STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let write_res = (|| -> Result<(), PackageError> {
        let file = File::create(&tmp_out).map_err(|e| PackageError::Io(e.to_string()))?;
        let mut zip = ZipWriter::new(file);

        for (rel_path, abs_path) in &files {
            let method = compression_for_path(rel_path);
            let options = SimpleFileOptions::default().compression_method(method);
            zip.start_file(rel_path, options)
                .map_err(|e| PackageError::Io(e.to_string()))?;
            let mut src = File::open(abs_path).map_err(|e| PackageError::Io(e.to_string()))?;
            io::copy(&mut src, &mut zip).map_err(|e| PackageError::Io(e.to_string()))?;
        }
        zip.finish().map_err(|e| PackageError::Io(e.to_string()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_out);
        return Err(err);
    }

    fs::rename(&tmp_out, out_file).map_err(|e| {
        let _ = fs::remove_file(&tmp_out);
        PackageError::Io(e.to_string())
    })?;
    Ok(manifest)
}

/// Parsed metadata and optional icon extracted from a `.wapk` archive without unpacking it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WapkMetadata {
    pub manifest: PackageManifest,
    pub icon_bytes: Option<Vec<u8>>,
    pub icon_ext: Option<String>,
}

/// Reads and validates a `.wapk` archive's `manifest.toml` and optional declared icon bytes
/// without extracting the archive to disk.
pub fn inspect_wapk_file(archive_path: &Path) -> Result<WapkMetadata, PackageError> {
    let file = File::open(archive_path).map_err(|e| PackageError::Io(e.to_string()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| PackageError::InvalidManifest(format!("invalid .wapk archive: {e}")))?;

    let manifest = {
        let mut mf = archive.by_name(MANIFEST_FILE).map_err(|_| {
            PackageError::InvalidManifest(format!("missing `{MANIFEST_FILE}` at archive root"))
        })?;
        let mut text = String::new();
        mf.read_to_string(&mut text)
            .map_err(|e| PackageError::InvalidManifest(format!("unreadable manifest: {e}")))?;
        PackageManifest::parse(&text)?
    };

    let (icon_bytes, icon_ext) = match &manifest.icon {
        Some(rel) => {
            let mut entry = archive.by_name(rel).map_err(|_| {
                PackageError::InvalidManifest(format!("declared icon `{rel}` missing from .wapk"))
            })?;
            let mut bytes = Vec::new();
            copy_bounded(&mut entry, &mut bytes, 16 * 1024 * 1024)?;
            let ext = Path::new(rel)
                .extension()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("png")
                .to_ascii_lowercase();
            (Some(bytes), Some(ext))
        }
        None => (None, None),
    };

    Ok(WapkMetadata {
        manifest,
        icon_bytes,
        icon_ext,
    })
}

/// Validates and copies an unpacked package directory (`<src_dir>/manifest.toml` + assets/binaries)
/// into `<packages_dir>/<id>/`.
pub fn install_package_directory(
    src_dir: &Path,
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    let manifest_path = src_dir.join(MANIFEST_FILE);
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|e| {
        PackageError::InvalidManifest(format!("failed to read {}: {e}", manifest_path.display()))
    })?;
    let manifest = PackageManifest::parse(&manifest_text)?;

    for (name, spec) in &manifest.components {
        if !src_dir.join(&spec.entry).is_file() {
            return Err(PackageError::InvalidManifest(format!(
                "component `{name}` entry `{}` not found in {}",
                spec.entry,
                src_dir.display()
            )));
        }
    }
    if let Some(icon) = &manifest.icon
        && !src_dir.join(icon).is_file()
    {
        return Err(PackageError::InvalidManifest(format!(
            "declared icon `{icon}` not found in {}",
            src_dir.display()
        )));
    }

    let mut files = Vec::new();
    collect_files_sorted(src_dir, src_dir, &mut files)?;

    fs::create_dir_all(packages_dir).map_err(|e| PackageError::Io(e.to_string()))?;
    let staging = make_staging_dir(packages_dir, &manifest.id)?;
    let copy_res = (|| -> Result<(), PackageError> {
        for (rel_path, abs_path) in &files {
            let dest = staging.join(rel_path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| PackageError::Io(e.to_string()))?;
            }
            fs::copy(abs_path, &dest).map_err(|e| PackageError::Io(e.to_string()))?;
        }
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    commit_staging_dir(&staging, &packages_dir.join(&manifest.id))?;
    Ok(manifest)
}

/// Validates and installs a `.wapk` archive from an on-disk file into `<packages_dir>/<id>/`.
pub fn install_wapk_file(
    archive_path: &Path,
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    let file = File::open(archive_path).map_err(|e| PackageError::Io(e.to_string()))?;
    install_wapk_reader(file, packages_dir, None)
}

/// Validates and installs a `.wapk` archive from in-memory bytes (ideal for mobile file handles /
/// streams or network downloads) into `<packages_dir>/<id>/`.
pub fn install_wapk_bytes(
    bytes: &[u8],
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    install_wapk_reader(Cursor::new(bytes), packages_dir, None)
}

/// Like [`install_wapk_bytes`], but rejects the archive before staging or committing if its
/// internal `manifest.toml` declares an `id` other than `expected_id`.
pub fn install_wapk_bytes_for_id(
    bytes: &[u8],
    expected_id: &str,
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    install_wapk_reader(Cursor::new(bytes), packages_dir, Some(expected_id))
}

fn install_wapk_reader<R: Read + Seek>(
    reader: R,
    packages_dir: &Path,
    expected_id: Option<&str>,
) -> Result<PackageManifest, PackageError> {
    let mut archive = ZipArchive::new(reader)
        .map_err(|e| PackageError::InvalidManifest(format!("invalid .wapk archive: {e}")))?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(PackageError::InvalidManifest(format!(
            ".wapk contains too many entries ({})",
            archive.len()
        )));
    }

    // 1. Parse and validate `manifest.toml` before creating any staging files.
    let manifest = {
        let mut mf = archive.by_name(MANIFEST_FILE).map_err(|_| {
            PackageError::InvalidManifest(format!("missing `{MANIFEST_FILE}` at archive root"))
        })?;
        let mut text = String::new();
        mf.read_to_string(&mut text)
            .map_err(|e| PackageError::InvalidManifest(format!("unreadable manifest: {e}")))?;
        PackageManifest::parse(&text)?
    };

    if let Some(expected) = expected_id
        && manifest.id != expected
    {
        return Err(PackageError::InvalidManifest(format!(
            "package id mismatch: source declared `{expected}`, but .wapk manifest has `{}`",
            manifest.id
        )));
    }

    // 2. Pre-validate every entry path (zip-slip & symlink guard) before writing anything.
    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| PackageError::Io(e.to_string()))?;
        if entry.is_symlink() {
            return Err(PackageError::InvalidManifest(format!(
                "symlinks are not permitted in .wapk (`{}`)",
                entry.name()
            )));
        }
        let cleaned = entry.name().trim_end_matches('/');
        if !cleaned.is_empty() {
            validate_relative_path(cleaned, "archive entry")?;
        }
    }

    // 3. Extract into a hidden staging directory inside `packages_dir` (same filesystem for rename).
    fs::create_dir_all(packages_dir).map_err(|e| PackageError::Io(e.to_string()))?;
    let staging = make_staging_dir(packages_dir, &manifest.id)?;

    let extract_res = (|| -> Result<(), PackageError> {
        let mut total_written: u64 = 0;
        for idx in 0..archive.len() {
            let mut entry = archive
                .by_index(idx)
                .map_err(|e| PackageError::Io(e.to_string()))?;
            let raw_name = entry.name().to_owned();
            if entry.is_dir() || raw_name.ends_with('/') {
                let rel = raw_name.trim_end_matches('/');
                if !rel.is_empty() {
                    fs::create_dir_all(staging.join(rel))
                        .map_err(|e| PackageError::Io(e.to_string()))?;
                }
                continue;
            }
            let dest = staging.join(&raw_name);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| PackageError::Io(e.to_string()))?;
            }
            let mut out = File::create(&dest).map_err(|e| PackageError::Io(e.to_string()))?;
            let written = copy_bounded(&mut entry, &mut out, MAX_UNPACKED_BYTES - total_written)?;
            total_written += written;
        }

        // Confirm declared entries and icon were actually present in the archive.
        for (name, spec) in &manifest.components {
            if !staging.join(&spec.entry).is_file() {
                return Err(PackageError::InvalidManifest(format!(
                    "component `{name}` entry `{}` missing from .wapk",
                    spec.entry
                )));
            }
        }
        if let Some(icon) = &manifest.icon
            && !staging.join(icon).is_file()
        {
            return Err(PackageError::InvalidManifest(format!(
                "declared icon `{icon}` missing from .wapk"
            )));
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    commit_staging_dir(&staging, &packages_dir.join(&manifest.id))?;
    Ok(manifest)
}

/// Wraps a bare `.wasm` component byte slice into an installed package under `<packages_dir>/<id>/`
/// with a generated `manifest.toml` (`presentation = "window"`).
///
/// Useful on mobile platforms (iOS Files / Android SAF) where picking a raw `.wasm` yields a
/// stream/handle rather than a persistent filesystem path.
pub fn install_bare_wasm_bytes(
    name_hint: &str,
    wasm_bytes: &[u8],
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    if wasm_bytes.is_empty() {
        return Err(PackageError::InvalidManifest(
            "empty .wasm component".to_owned(),
        ));
    }

    let stem = Path::new(name_hint)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("app");
    let id = sanitize_package_id(stem);
    let display_name = display_name_from_stem(stem);
    let entry_rel = format!("bin/{id}.wasm");

    let mut components = BTreeMap::new();
    components.insert(
        "main".to_owned(),
        ComponentSpec {
            entry: entry_rel.clone(),
            runner: "wasm".to_owned(),
            presentation: Presentation::Window,
        },
    );
    let manifest = PackageManifest {
        id: id.clone(),
        slug: None,
        name: display_name,
        version: None,
        description: None,
        homepage: None,
        repository: None,
        license: None,
        icon: None,
        default: Some("main".to_owned()),
        dependencies: Vec::new(),
        components,
    };
    let manifest_toml = manifest.to_toml_string()?;

    fs::create_dir_all(packages_dir).map_err(|e| PackageError::Io(e.to_string()))?;
    let staging = make_staging_dir(packages_dir, &id)?;
    let write_res = (|| -> Result<(), PackageError> {
        fs::create_dir_all(staging.join("bin")).map_err(|e| PackageError::Io(e.to_string()))?;
        fs::write(staging.join(MANIFEST_FILE), manifest_toml)
            .map_err(|e| PackageError::Io(e.to_string()))?;
        fs::write(staging.join(&entry_rel), wasm_bytes)
            .map_err(|e| PackageError::Io(e.to_string()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    commit_staging_dir(&staging, &packages_dir.join(&id))?;
    Ok(manifest)
}

/// Removes an installed package `<packages_dir>/<id>/`, pruning any empty parent namespace
/// directories up to `packages_dir`. Returns `true` if the package existed.
pub fn uninstall_package(id: &str, packages_dir: &Path) -> Result<bool, PackageError> {
    validate_package_id(id)?;
    let target = packages_dir.join(id);
    if !target.exists() {
        return Ok(false);
    }
    fs::remove_dir_all(&target).map_err(|e| PackageError::Io(e.to_string()))?;
    let mut parent = target.parent();
    while let Some(dir) = parent {
        if dir == packages_dir {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
    Ok(true)
}

fn make_staging_dir(packages_dir: &Path, id: &str) -> Result<PathBuf, PackageError> {
    let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stem = package_file_stem(id);
    let staging = packages_dir.join(format!(".staging-{stem}-{pid}-{seq}"));
    fs::create_dir_all(&staging).map_err(|e| PackageError::Io(e.to_string()))?;
    Ok(staging)
}

fn commit_staging_dir(staging: &Path, dest: &Path) -> Result<(), PackageError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            let _ = fs::remove_dir_all(staging);
            PackageError::Io(e.to_string())
        })?;
    }
    if dest.exists() {
        let backup = dest.with_file_name(format!(
            ".replacing-{}-{}",
            dest.file_name().and_then(|s| s.to_str()).unwrap_or("pkg"),
            STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::rename(dest, &backup).map_err(|e| {
            let _ = fs::remove_dir_all(staging);
            PackageError::Io(e.to_string())
        })?;
        if let Err(err) = fs::rename(staging, dest) {
            let _ = fs::rename(&backup, dest);
            let _ = fs::remove_dir_all(staging);
            return Err(PackageError::Io(err.to_string()));
        }
        let _ = fs::remove_dir_all(&backup);
    } else {
        fs::rename(staging, dest).map_err(|e| {
            let _ = fs::remove_dir_all(staging);
            PackageError::Io(e.to_string())
        })?;
    }
    Ok(())
}

fn collect_files_sorted(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), PackageError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| PackageError::Io(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| PackageError::Io(e.to_string()))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name();
        if name == ".DS_Store" {
            continue;
        }
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| PackageError::Io(e.to_string()))?;
        if file_type.is_symlink() {
            return Err(PackageError::InvalidManifest(format!(
                "symlinks cannot be packed into .wapk: {}",
                path.display()
            )));
        }
        if file_type.is_dir() {
            collect_files_sorted(root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| PackageError::Io(e.to_string()))?;
            let rel_str = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            validate_relative_path(&rel_str, "package file")?;
            out.push((rel_str, path));
        }
    }
    Ok(())
}

fn compression_for_path(rel_path: &str) -> CompressionMethod {
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
    {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    }
}

fn copy_bounded<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    limit: u64,
) -> Result<u64, PackageError> {
    let mut buf = [0u8; 32 * 1024];
    let mut written: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| PackageError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > limit {
            return Err(PackageError::InvalidManifest(
                ".wapk archive exceeds maximum unpacked size".to_owned(),
            ));
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| PackageError::Io(e.to_string()))?;
    }
    Ok(written)
}

fn sanitize_package_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(['-', '.']);
    if trimmed.is_empty() {
        "app".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn display_name_from_stem(stem: &str) -> String {
    stem.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DirPackageStore, PackageStore};
    use std::sync::Arc;
    use tempfile::tempdir;
    use waos_cap_files::HostDirectory;

    fn write_sample_pkg(dir: &Path) {
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("assets")).unwrap();
        fs::write(
            dir.join(MANIFEST_FILE),
            r#"
id = "demo-notes"
name = "Notes"
version = "1.2.0"
description = "Minimal notes app"
icon = "assets/icon.png"
default = "main"

[components.main]
entry = "bin/notes.wasm"
presentation = "window"
"#,
        )
        .unwrap();
        fs::write(dir.join("bin/notes.wasm"), b"\0asm\x01\x00\x00\x00demo").unwrap();
        fs::write(dir.join("assets/icon.png"), b"\x89PNG\r\n\x1a\nfake-icon").unwrap();
    }

    #[tokio::test]
    async fn pack_install_read_icon_and_uninstall_roundtrip() {
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src-notes");
        let wapk = tmp.path().join("notes.wapk");
        let pkgs = tmp.path().join("packages");
        write_sample_pkg(&src);

        let packed = pack_directory(&src, &wapk).unwrap();
        assert_eq!(packed.id, "demo-notes");
        assert_eq!(packed.version.as_deref(), Some("1.2.0"));
        assert!(packed.is_window_app());

        let installed = install_wapk_file(&wapk, &pkgs).unwrap();
        assert_eq!(installed, packed);

        let store = DirPackageStore::new(Arc::new(HostDirectory::open(&pkgs).unwrap()));
        let listed = store.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "demo-notes");

        let pkg = store.get("demo-notes").await.unwrap();
        let icon = pkg.read_icon().await.unwrap();
        assert_eq!(icon.as_deref(), Some(&b"\x89PNG\r\n\x1a\nfake-icon"[..]));

        // Re-installing (upgrade) succeeds cleanly without leaving hidden temp dirs behind.
        let bytes = fs::read(&wapk).unwrap();
        install_wapk_bytes(&bytes, &pkgs).unwrap();
        assert!(store.get("demo-notes").await.is_ok());

        assert!(uninstall_package("demo-notes", &pkgs).unwrap());
        assert!(!uninstall_package("demo-notes", &pkgs).unwrap());
        assert!(store.list().await.unwrap().is_empty());
    }

    #[test]
    fn install_rejects_zip_slip_paths() {
        let tmp = tempdir().unwrap();
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut buf);
            let opts = SimpleFileOptions::default();
            zip.start_file("manifest.toml", opts).unwrap();
            zip.write_all(
                br#"
id = "evil"
name = "Evil"
default = "main"
[components.main]
entry = "bin/a.wasm"
"#,
            )
            .unwrap();
            zip.start_file("../escape.txt", opts).unwrap();
            zip.write_all(b"pwn").unwrap();
            zip.finish().unwrap();
        }

        let err = install_wapk_bytes(buf.get_ref(), tmp.path()).unwrap_err();
        assert!(matches!(err, PackageError::InvalidManifest(_)));
        assert!(!tmp.path().join("evil").exists());
    }

    #[test]
    fn install_bare_wasm_generates_window_package() {
        let tmp = tempdir().unwrap();
        let manifest =
            install_bare_wasm_bytes("my_cool-app.wasm", b"\0asm\x01\x00\x00\x00", tmp.path())
                .unwrap();
        assert_eq!(manifest.id, "my_cool-app");
        assert_eq!(manifest.name, "My Cool App");
        assert!(manifest.is_window_app());
        assert!(
            tmp.path()
                .join("my_cool-app/bin/my_cool-app.wasm")
                .is_file()
        );
    }
}
