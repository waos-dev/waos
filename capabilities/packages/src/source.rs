//! Static package source protocol (`index.json`), source URL normalization, SHA-256 verification,
//! and local repository index generation.
//!
//! A WaOS package source is any folder or HTTP URL serving an `index.json` alongside `.wapk`
//! files and optional extracted icons:
//! - Local directory: `file:///path/to/repo` or `/path/to/repo`
//! - Static HTTP(S) / LAN server: `http://192.168.1.10:8080` or `https://list.waos.app`
//! - GitHub Releases: `github.com/<owner>/<repo>` -> `releases/latest/download/index.json`

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::archive::{
    WAPK_EXTENSION, inspect_wapk_file, install_wapk_bytes, install_wapk_bytes_for_id,
};
use crate::manifest::{package_file_stem, validate_relative_path};
use crate::{PackageError, PackageManifest, Presentation};

/// Canonical filename of a static package source index.
pub const INDEX_FILE: &str = "index.json";

/// Filename for persisted user package sources under WaOS's state root (`~/.waos/sources.json`).
pub const SOURCES_FILE: &str = "sources.json";

/// Default official WaOS package catalog domain (resolved via RFC 8615 `.well-known/waos/index.json`).
pub const DEFAULT_OFFICIAL_SOURCE: &str = "list.waos.app";

/// Persistent list of configured package source specifiers (`<state_root>/sources.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesConfig {
    pub sources: Vec<String>,
}

impl SourcesConfig {
    pub fn path(state_root: &Path) -> PathBuf {
        state_root.join(SOURCES_FILE)
    }

    pub fn load(state_root: &Path) -> Result<Self, PackageError> {
        let path = Self::path(state_root);
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&path)
            .map_err(|e| PackageError::Io(format!("failed to read {}: {e}", path.display())))?;
        serde_json::from_str(&text)
            .map_err(|e| PackageError::InvalidManifest(format!("invalid {}: {e}", path.display())))
    }

    pub fn save(&self, state_root: &Path) -> Result<(), PackageError> {
        fs::create_dir_all(state_root).map_err(|e| {
            PackageError::Io(format!("failed to create {}: {e}", state_root.display()))
        })?;
        let path = Self::path(state_root);
        let tmp = state_root.join(format!(".{SOURCES_FILE}.tmp"));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| PackageError::InvalidManifest(format!("failed to encode sources: {e}")))?;
        fs::write(&tmp, format!("{json}\n"))
            .map_err(|e| PackageError::Io(format!("failed to write {}: {e}", tmp.display())))?;
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            PackageError::Io(format!("failed to save {}: {e}", path.display()))
        })
    }

    /// Seeds `sources.json` with `defaults` only if the file does not exist yet.
    ///
    /// Once created (even if the user later removes all sources), this becomes a no-op so explicit
    /// user removals are respected.
    pub fn seed_default_if_missing(
        state_root: &Path,
        defaults: &[&str],
    ) -> Result<bool, PackageError> {
        if Self::path(state_root).is_file() {
            return Ok(false);
        }
        let mut cfg = Self::default();
        for &spec in defaults {
            cfg.add(spec.to_owned())?;
        }
        cfg.save(state_root)?;
        Ok(true)
    }

    /// Validates and adds `spec` if not already present, returning `true` when inserted.
    pub fn add(&mut self, spec: String) -> Result<bool, PackageError> {
        let trimmed = spec.trim().to_owned();
        resolve_source_location(&trimmed)?;
        if self.sources.iter().any(|s| s == &trimmed) {
            return Ok(false);
        }
        self.sources.push(trimmed);
        Ok(true)
    }

    /// Removes `spec`, returning `true` if it was present.
    pub fn remove(&mut self, spec: &str) -> bool {
        let trimmed = spec.trim();
        let before = self.sources.len();
        self.sources.retain(|s| s != trimmed);
        self.sources.len() != before
    }
}

/// Root JSON document served by a static WaOS package source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIndex {
    pub packages: Vec<SourcePackage>,
}

/// One installable package entry inside a [`SourceIndex`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePackage {
    pub id: String,
    /// Optional human-friendly short name (defaults to the final path segment of `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default)]
    pub presentation: Presentation,
    /// CLI command names exposed in `/bin` by this package (e.g. `["rg"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// Canonical IDs of packages required by this package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// Optional relative path or URL to an extracted icon image (e.g. `waos.app-zed.png`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Relative path or URL to the `.wapk` file from the directory holding `index.json`.
    pub package: String,
    /// Size of the `.wapk` archive in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Lowercase hex SHA-256 digest of the `.wapk` file bytes.
    pub sha256: String,
}

impl SourcePackage {
    /// Short CLI-friendly package name: explicit `slug` if present, else the final segment of `id`.
    pub fn effective_slug(&self) -> &str {
        self.slug
            .as_deref()
            .unwrap_or_else(|| self.id.rsplit('/').next().unwrap_or(&self.id))
    }
}

impl SourceIndex {
    pub fn parse_json(json: &str) -> Result<Self, PackageError> {
        let index: Self = serde_json::from_str(json)
            .map_err(|e| PackageError::InvalidManifest(format!("invalid source index: {e}")))?;
        index.validate()?;
        Ok(index)
    }

    pub fn to_json_pretty(&self) -> Result<String, PackageError> {
        serde_json::to_string_pretty(self)
            .map_err(|e| PackageError::InvalidManifest(format!("failed to encode index: {e}")))
    }

    pub fn find(&self, id: &str) -> Option<&SourcePackage> {
        self.packages.iter().find(|p| p.id == id)
    }

    /// Resolves `query` against the index, returning a clear error when a short name matches
    /// multiple packages in the same source.
    ///
    /// Match order:
    /// 1. Exact canonical `id` match (e.g. `waos.app/ripgrep` or `github.com/alice/notes`).
    /// 2. For short queries (no `/` and no `.`), unique match against `effective_slug()` or any
    ///    exposed command in `commands`.
    pub fn resolve_query(&self, query: &str) -> Result<&SourcePackage, PackageError> {
        if let Some(exact) = self.find(query) {
            return Ok(exact);
        }
        if query.contains('/') || query.contains('.') {
            return Err(PackageError::NotFound(query.to_owned()));
        }
        let matches: Vec<&SourcePackage> = self
            .packages
            .iter()
            .filter(|pkg| {
                pkg.effective_slug() == query || pkg.commands.iter().any(|cmd| cmd == query)
            })
            .collect();
        match matches.as_slice() {
            [only] => Ok(only),
            [] => Err(PackageError::NotFound(query.to_owned())),
            many => {
                let candidates = many.iter().map(|p| p.id.clone()).collect();
                Err(PackageError::Ambiguous {
                    query: query.to_owned(),
                    candidates,
                })
            }
        }
    }

    /// Convenience wrapper over [`Self::resolve_query`] returning `Option`.
    pub fn resolve(&self, query: &str) -> Option<&SourcePackage> {
        self.resolve_query(query).ok()
    }

    pub fn validate(&self) -> Result<(), PackageError> {
        for pkg in &self.packages {
            crate::manifest::validate_package_id(&pkg.id)?;
            if pkg.name.trim().is_empty() {
                return Err(PackageError::InvalidManifest(format!(
                    "source entry `{}` has empty name",
                    pkg.id
                )));
            }
            if !is_http_url(&pkg.package) {
                validate_relative_path(&pkg.package, "source.package")?;
            }
            if let Some(icon) = &pkg.icon
                && !is_http_url(icon)
            {
                validate_relative_path(icon, "source.icon")?;
            }
            if pkg.sha256.len() != 64 || !pkg.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(PackageError::InvalidManifest(format!(
                    "source entry `{}` has invalid sha256 `{}`",
                    pkg.id, pkg.sha256
                )));
            }
            for dep in &pkg.dependencies {
                crate::manifest::validate_package_id(dep)?;
            }
        }
        Ok(())
    }
}

/// Normalized target location for a user-supplied source specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageSourceLocation {
    /// Local filesystem directory containing `index.json` and `.wapk` files.
    LocalDir(PathBuf),
    /// Remote HTTP(S) static index and its base URL for resolving relative package/icon paths.
    Http { index_url: String, base_url: String },
}

type SourceRule = fn(&str) -> Option<PackageSourceLocation>;

/// Ordered source-specifier resolution rules, from most explicit to most implicit.
const SOURCE_RULES: &[SourceRule] = &[
    parse_file_uri,
    parse_github_releases,
    parse_http_url,
    parse_local_path,
    parse_lan_host,
    parse_well_known_domain,
    parse_bare_https_path,
];

/// Derives a direct publisher package source specifier from a Go-style canonical package ID
/// so users can run `waos install github.com/alice/notes` or `waos install alice.dev/notes`
/// without first subscribing to that source.
///
/// - `github.com/<owner>/<repo>` -> `Some("github.com/<owner>/<repo>")` (GitHub Releases)
/// - `<domain>/<path...>` (first segment contains `.`) -> `Some("<domain>")` (RFC 8615 `.well-known`)
/// - Short names without `/` -> `None` (resolved only through configured sources)
pub fn direct_source_for_package_id(id: &str) -> Option<String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || is_http_url(trimmed)
        || trimmed.starts_with("file://")
    {
        return None;
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.len() < 2 || segments.iter().any(|s| s.is_empty()) {
        return None;
    }
    let host = segments[0];
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') {
        return None;
    }
    if host == "github.com" && segments.len() >= 3 {
        return Some(format!("github.com/{}/{}", segments[1], segments[2]));
    }
    Some(host.to_owned())
}

/// Normalizes a source specifier into a [`PackageSourceLocation`] by applying [`SOURCE_RULES`]:
/// - `file:///path/to/repo` -> `LocalDir`
/// - `github.com/<owner>/<repo>` -> GitHub Releases latest `index.json`
/// - `http(s)://...` -> direct `index.json` or `<url>/index.json`
/// - local path (`/path`, `./repo`, `../repo`, or existing path) -> `LocalDir`
/// - `host:port` / `localhost` / IPv4 -> `http://<spec>/index.json`
/// - bare domain (`list.waos.app`) -> `https://<domain>/.well-known/waos/index.json`
/// - `domain/path` -> `https://<spec>/index.json`
pub fn resolve_source_location(spec: &str) -> Result<PackageSourceLocation, PackageError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(PackageError::InvalidManifest(
            "package source cannot be empty".to_owned(),
        ));
    }
    SOURCE_RULES
        .iter()
        .find_map(|rule| rule(trimmed))
        .ok_or_else(|| PackageError::InvalidManifest(format!("invalid package source `{trimmed}`")))
}

fn parse_file_uri(spec: &str) -> Option<PackageSourceLocation> {
    let path = spec.strip_prefix("file://")?;
    Some(PackageSourceLocation::LocalDir(strip_index_filename(
        PathBuf::from(path),
        Path::new("/"),
    )))
}

fn parse_github_releases(spec: &str) -> Option<PackageSourceLocation> {
    let repo = parse_github_repo(spec)?;
    Some(http_location_at_base(format!(
        "https://github.com/{repo}/releases/latest/download/"
    )))
}

fn parse_http_url(spec: &str) -> Option<PackageSourceLocation> {
    is_http_url(spec).then(|| http_location_from_url(spec))
}

fn parse_local_path(spec: &str) -> Option<PackageSourceLocation> {
    let path = Path::new(spec);
    let looks_local = spec.starts_with('/')
        || spec.starts_with("./")
        || spec.starts_with("../")
        || spec == "."
        || path.exists();
    looks_local.then(|| {
        PackageSourceLocation::LocalDir(strip_index_filename(path.to_path_buf(), Path::new(".")))
    })
}

fn parse_lan_host(spec: &str) -> Option<PackageSourceLocation> {
    let trimmed = spec.trim_end_matches('/');
    looks_like_lan_or_port(trimmed)
        .then(|| http_location_from_url(&format!("http://{trimmed}/{INDEX_FILE}")))
}

fn parse_well_known_domain(spec: &str) -> Option<PackageSourceLocation> {
    let trimmed = spec.trim_end_matches('/');
    (!trimmed.contains('/'))
        .then(|| http_location_at_base(format!("https://{trimmed}/.well-known/waos/")))
}

fn parse_bare_https_path(spec: &str) -> Option<PackageSourceLocation> {
    let trimmed = spec.trim_end_matches('/');
    Some(http_location_from_url(&format!("https://{trimmed}")))
}

fn strip_index_filename(path: PathBuf, fallback_parent: &Path) -> PathBuf {
    if path.file_name().and_then(|n| n.to_str()) == Some(INDEX_FILE) {
        path.parent().unwrap_or(fallback_parent).to_path_buf()
    } else {
        path
    }
}

fn http_location_at_base(base_url: String) -> PackageSourceLocation {
    let index_url = format!("{base_url}{INDEX_FILE}");
    PackageSourceLocation::Http {
        index_url,
        base_url,
    }
}

/// Resolves a package or icon path relative to a source's `base_url`.
pub fn resolve_relative_url(base_url: &str, relative_or_url: &str) -> String {
    if is_http_url(relative_or_url) {
        return relative_or_url.to_owned();
    }
    let base = base_url.trim_end_matches('/');
    let rel = relative_or_url.trim_start_matches('/');
    format!("{base}/{rel}")
}

/// Computes the lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

/// Verifies `bytes` against `expected_sha256` and installs the `.wapk` into `<packages_dir>/<id>/`.
pub fn install_verified_wapk_bytes(
    bytes: &[u8],
    expected_sha256: &str,
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    let actual = sha256_hex(bytes);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(PackageError::InvalidManifest(format!(
            "sha256 mismatch: expected {expected_sha256}, got {actual}"
        )));
    }
    install_wapk_bytes(bytes, packages_dir)
}

/// Verifies `bytes` against `expected_sha256` AND checks that the `.wapk` archive's internal
/// `manifest.toml` declares `id == expected_id` before unpacking into `packages_dir`.
pub fn install_verified_wapk_bytes_for(
    bytes: &[u8],
    expected_sha256: &str,
    expected_id: &str,
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    let actual = sha256_hex(bytes);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(PackageError::InvalidManifest(format!(
            "sha256 mismatch: expected {expected_sha256}, got {actual}"
        )));
    }
    install_wapk_bytes_for_id(bytes, expected_id, packages_dir)
}

/// Scans `repo_dir` for `.wapk` files, extracts optional package icons beside them (flat layout
/// compatible with GitHub Releases), computes SHA-256 digests, writes `repo_dir/index.json`, and
/// returns the generated [`SourceIndex`].
pub fn build_source_index(repo_dir: &Path) -> Result<SourceIndex, PackageError> {
    if !repo_dir.is_dir() {
        return Err(PackageError::Io(format!(
            "repository directory does not exist: {}",
            repo_dir.display()
        )));
    }

    let mut wapk_files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(repo_dir).map_err(|e| PackageError::Io(e.to_string()))? {
        let entry = entry.map_err(|e| PackageError::Io(e.to_string()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) == Some(WAPK_EXTENSION) {
            wapk_files.push(path);
        }
    }
    wapk_files.sort();

    let mut by_id: BTreeMap<String, SourcePackage> = BTreeMap::new();
    for wapk_path in wapk_files {
        let meta = inspect_wapk_file(&wapk_path)?;
        let bytes = fs::read(&wapk_path).map_err(|e| PackageError::Io(e.to_string()))?;
        let sha256 = sha256_hex(&bytes);
        let file_name = wapk_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| PackageError::Io("non-UTF-8 .wapk filename".to_owned()))?
            .to_owned();

        let icon = if let (Some(icon_bytes), Some(ext)) = (meta.icon_bytes, meta.icon_ext) {
            let rel_icon = format!("{}.{ext}", package_file_stem(&meta.manifest.id));
            fs::write(repo_dir.join(&rel_icon), &icon_bytes)
                .map_err(|e| PackageError::Io(e.to_string()))?;
            Some(rel_icon)
        } else {
            None
        };

        let presentation = if meta.manifest.is_window_app() {
            Presentation::Window
        } else {
            Presentation::Terminal
        };
        let commands = meta.manifest.command_names();
        let slug = Some(meta.manifest.effective_slug().to_owned());

        let entry = SourcePackage {
            id: meta.manifest.id.clone(),
            slug,
            name: meta.manifest.name,
            version: meta.manifest.version,
            description: meta.manifest.description,
            homepage: meta.manifest.homepage,
            repository: meta.manifest.repository,
            license: meta.manifest.license,
            presentation,
            commands,
            dependencies: meta.manifest.dependencies,
            icon,
            package: file_name,
            size: Some(bytes.len() as u64),
            sha256,
        };
        by_id.insert(entry.id.clone(), entry);
    }

    let index = SourceIndex {
        packages: by_id.into_values().collect(),
    };
    let json = index.to_json_pretty()?;
    let tmp_path = repo_dir.join(format!(".{INDEX_FILE}.tmp"));
    fs::write(&tmp_path, format!("{json}\n")).map_err(|e| PackageError::Io(e.to_string()))?;
    fs::rename(&tmp_path, repo_dir.join(INDEX_FILE)).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        PackageError::Io(e.to_string())
    })?;
    Ok(index)
}

/// Reads `repo_dir/index.json`, locates `pkg_id`, verifies its `.wapk` SHA-256, and installs it
/// into `packages_dir`.
pub fn install_from_local_source(
    repo_dir: &Path,
    pkg_id: &str,
    packages_dir: &Path,
) -> Result<PackageManifest, PackageError> {
    let index_text = fs::read_to_string(repo_dir.join(INDEX_FILE))
        .map_err(|e| PackageError::Io(format!("failed to read {}: {e}", INDEX_FILE)))?;
    let index = SourceIndex::parse_json(&index_text)?;
    let entry = index.resolve_query(pkg_id)?;
    if is_http_url(&entry.package) {
        return Err(PackageError::InvalidManifest(format!(
            "local source entry `{pkg_id}` points to remote URL `{}`",
            entry.package
        )));
    }
    let wapk_bytes = fs::read(repo_dir.join(&entry.package))
        .map_err(|e| PackageError::Io(format!("failed to read `{}`: {e}", entry.package)))?;
    install_verified_wapk_bytes_for(&wapk_bytes, &entry.sha256, &entry.id, packages_dir)
}

fn is_http_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn http_location_from_url(url: &str) -> PackageSourceLocation {
    if let Some(prefix) = url.strip_suffix(&format!("/{INDEX_FILE}")) {
        return PackageSourceLocation::Http {
            index_url: url.to_owned(),
            base_url: format!("{prefix}/"),
        };
    }
    let trimmed = url.trim_end_matches('/');
    PackageSourceLocation::Http {
        index_url: format!("{trimmed}/{INDEX_FILE}"),
        base_url: format!("{trimmed}/"),
    }
}

fn parse_github_repo(spec: &str) -> Option<String> {
    let rest = spec
        .strip_prefix("https://github.com/")
        .or_else(|| spec.strip_prefix("http://github.com/"))
        .or_else(|| spec.strip_prefix("github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn looks_like_lan_or_port(spec: &str) -> bool {
    let host = spec.split('/').next().unwrap_or(spec);
    host.contains(':')
        || host == "localhost"
        || host
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::pack_directory;

    #[test]
    fn resolves_local_http_lan_domain_and_github_sources() {
        assert_eq!(
            resolve_source_location("github.com/waos-dev/zed").unwrap(),
            PackageSourceLocation::Http {
                index_url: "https://github.com/waos-dev/zed/releases/latest/download/index.json"
                    .to_owned(),
                base_url: "https://github.com/waos-dev/zed/releases/latest/download/".to_owned(),
            }
        );
        assert_eq!(
            resolve_source_location("list.waos.app").unwrap(),
            PackageSourceLocation::Http {
                index_url: "https://list.waos.app/.well-known/waos/index.json".to_owned(),
                base_url: "https://list.waos.app/.well-known/waos/".to_owned(),
            }
        );
        assert_eq!(
            resolve_source_location("192.168.1.42:8080").unwrap(),
            PackageSourceLocation::Http {
                index_url: "http://192.168.1.42:8080/index.json".to_owned(),
                base_url: "http://192.168.1.42:8080/".to_owned(),
            }
        );
        assert_eq!(
            resolve_source_location("http://127.0.0.1:9000/repo/index.json").unwrap(),
            PackageSourceLocation::Http {
                index_url: "http://127.0.0.1:9000/repo/index.json".to_owned(),
                base_url: "http://127.0.0.1:9000/repo/".to_owned(),
            }
        );
        assert_eq!(
            resolve_source_location("file:///tmp/my-repo").unwrap(),
            PackageSourceLocation::LocalDir(PathBuf::from("/tmp/my-repo"))
        );
        assert_eq!(
            resolve_relative_url("http://192.168.1.42:8080/", "zed-0.1.0.wapk"),
            "http://192.168.1.42:8080/zed-0.1.0.wapk"
        );
    }

    #[test]
    fn build_index_extracts_icon_computes_sha256_and_installs_verified() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("pkg-src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::create_dir_all(src.join("assets")).unwrap();
        fs::write(
            src.join("manifest.toml"),
            r#"
id = "demo"
name = "Demo App"
version = "0.2.0"
description = "Test demo"
icon = "assets/icon.png"
default = "main"

[components.main]
entry = "bin/demo.wasm"
presentation = "window"
"#,
        )
        .unwrap();
        fs::write(src.join("bin/demo.wasm"), b"\0asm\x01\0\0\0").unwrap();
        fs::write(src.join("assets/icon.png"), b"fakepng").unwrap();

        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        pack_directory(&src, &repo.join("demo-0.2.0.wapk")).unwrap();

        let index = build_source_index(&repo).unwrap();
        assert_eq!(index.packages.len(), 1);
        let entry = &index.packages[0];
        assert_eq!(entry.id, "demo");
        assert_eq!(entry.version.as_deref(), Some("0.2.0"));
        assert_eq!(entry.presentation, Presentation::Window);
        assert_eq!(entry.icon.as_deref(), Some("demo.png"));
        assert_eq!(fs::read(repo.join("demo.png")).unwrap(), b"fakepng");

        // Verified install succeeds.
        let install_dir = tmp.path().join("installed");
        let installed = install_from_local_source(&repo, "demo", &install_dir).unwrap();
        assert_eq!(installed.id, "demo");
        assert!(install_dir.join("demo/bin/demo.wasm").is_file());

        // Tampered sha256 fails cleanly.
        let bad = install_verified_wapk_bytes(b"corrupt", &entry.sha256, &install_dir);
        assert!(matches!(bad, Err(PackageError::InvalidManifest(_))));
    }

    #[test]
    fn go_style_package_id_installs_nested_resolves_short_and_derives_direct_source() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("rg-src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(
            src.join("manifest.toml"),
            r#"
id = "waos.app/ripgrep"
name = "ripgrep"
version = "16.0.0"
description = "Fast recursive regex search"
homepage = "https://github.com/BurntSushi/ripgrep"
repository = "https://github.com/BurntSushi/ripgrep"
license = "MIT OR Unlicense"
default = "rg"

[components.rg]
entry = "bin/rg.wasm"
presentation = "terminal"
"#,
        )
        .unwrap();
        fs::write(src.join("bin/rg.wasm"), b"\0asm\x01\0\0\0").unwrap();

        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        pack_directory(&src, &repo.join("waos.app-ripgrep-16.0.0.wapk")).unwrap();

        let index = build_source_index(&repo).unwrap();
        let entry = &index.packages[0];
        assert_eq!(entry.id, "waos.app/ripgrep");
        assert_eq!(entry.effective_slug(), "ripgrep");
        assert_eq!(entry.commands, vec!["rg"]);
        assert_eq!(entry.license.as_deref(), Some("MIT OR Unlicense"));
        assert!(entry.size.unwrap_or(0) > 0);
        // Resolves by full Go-style id, command name, or short slug.
        assert_eq!(
            index.resolve("waos.app/ripgrep").map(|p| p.id.as_str()),
            Some("waos.app/ripgrep")
        );
        assert_eq!(
            index.resolve("rg").map(|p| p.id.as_str()),
            Some("waos.app/ripgrep")
        );
        assert_eq!(
            index.resolve("ripgrep").map(|p| p.id.as_str()),
            Some("waos.app/ripgrep")
        );

        // Installs cleanly into nested `<packages_dir>/waos.app/ripgrep/` and prunes empty parent on uninstall.
        let install_dir = tmp.path().join("installed");
        let installed = install_from_local_source(&repo, "rg", &install_dir).unwrap();
        assert_eq!(installed.id, "waos.app/ripgrep");
        assert!(install_dir.join("waos.app/ripgrep/bin/rg.wasm").is_file());
        assert!(crate::archive::uninstall_package("waos.app/ripgrep", &install_dir).unwrap());
        assert!(!install_dir.join("waos.app").exists());

        // Direct publisher source derivation matches `go install` semantics (including GitHub monorepos).
        assert_eq!(
            direct_source_for_package_id("github.com/alice/notes").as_deref(),
            Some("github.com/alice/notes")
        );
        assert_eq!(
            direct_source_for_package_id("github.com/alice/tools/ripgrep").as_deref(),
            Some("github.com/alice/tools")
        );
        assert_eq!(
            direct_source_for_package_id("alice.dev/notes").as_deref(),
            Some("alice.dev")
        );
        assert_eq!(direct_source_for_package_id("ripgrep"), None);

        // Verified install rejects `.wapk` archives whose internal manifest.id differs from index entry.
        let wapk_bytes = fs::read(repo.join("waos.app-ripgrep-16.0.0.wapk")).unwrap();
        let mismatch = install_verified_wapk_bytes_for(
            &wapk_bytes,
            &entry.sha256,
            "alice.dev/ripgrep",
            &install_dir,
        );
        assert!(matches!(mismatch, Err(PackageError::InvalidManifest(_))));
        assert!(!install_dir.join("waos.app/ripgrep").exists());

        // Ambiguous short-name query returns dedicated PackageError::Ambiguous.
        let mut dup = entry.clone();
        dup.id = "alice.dev/ripgrep".into();
        let ambig_index = SourceIndex {
            packages: vec![entry.clone(), dup],
        };
        assert!(matches!(
            ambig_index.resolve_query("ripgrep"),
            Err(PackageError::Ambiguous { .. })
        ));

        // Default source seeding runs once and respects subsequent user removal.
        let state = tmp.path().join("state");
        assert!(
            SourcesConfig::seed_default_if_missing(&state, &[DEFAULT_OFFICIAL_SOURCE]).unwrap()
        );
        assert_eq!(
            SourcesConfig::load(&state).unwrap().sources,
            vec![DEFAULT_OFFICIAL_SOURCE]
        );
        let mut cfg = SourcesConfig::load(&state).unwrap();
        assert!(cfg.remove(DEFAULT_OFFICIAL_SOURCE));
        cfg.save(&state).unwrap();
        assert!(
            !SourcesConfig::seed_default_if_missing(&state, &[DEFAULT_OFFICIAL_SOURCE]).unwrap()
        );
        assert!(SourcesConfig::load(&state).unwrap().sources.is_empty());
    }
}
