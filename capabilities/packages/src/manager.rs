//! OS-level package & source management capability (`CAP_PACKAGES_MANAGE = "packages.manage"`).
//!
//! Separates privileged package mutation (managing configured sources, fetching remote indexes,
//! installing SHA-256 verified `.wapk` archives, and uninstalling packages) from read-only
//! discovery (`packages.read`). Both host frontends (CLI, Desktop Launcher, Mobile Deck) and
//! future sandboxed guest package-manager CLIs share this single implementation.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;
use waos_cap_http::{HttpClient, HttpRequest, HttpRequestOptions};
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};

use crate::archive::{
    install_bare_wasm_bytes, install_package_directory, install_wapk_bytes, install_wapk_file,
    uninstall_package,
};
use crate::source::{
    INDEX_FILE, PackageSourceLocation, SourceIndex, SourcesConfig, direct_source_for_package_id,
    install_verified_wapk_bytes, install_verified_wapk_bytes_for, resolve_relative_url,
    resolve_source_location,
};
use crate::{PackageError, PackageManifest, resolve_installed_package};

/// Permission capability identifier for mutating package sources and installed packages
/// (`/svc/packages.manage`).
pub const CAP_PACKAGES_MANAGE: &str = "packages.manage";

const MAX_REDIRECTS: usize = 5;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Progress snapshot reported while installing a package from a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallProgress {
    /// Fetching source index metadata before download starts.
    Resolving,
    /// Streaming `.wapk` bytes (`total` from HTTP `Content-Length` or source index metadata).
    Downloading { downloaded: u64, total: Option<u64> },
    /// Verifying SHA-256 digest and unpacking into the package store.
    Installing,
}

/// Thread-safe callback receiving [`InstallProgress`] updates during installation.
pub type ProgressCallback = Arc<dyn Fn(InstallProgress) + Send + Sync>;

/// Underlying OS package and source manager.
#[async_trait]
pub trait PackageManager: Send + Sync + 'static {
    /// Lists all configured package source specifiers in priority order.
    async fn list_sources(&self) -> Result<Vec<String>, PackageError>;

    /// Validates and persists a new package source; returns `true` if newly added.
    async fn add_source(&self, spec: &str) -> Result<bool, PackageError>;

    /// Removes a configured package source; returns `true` if it was present.
    async fn remove_source(&self, spec: &str) -> Result<bool, PackageError>;

    /// Fetches and validates `index.json` from a local or HTTP(S) package source.
    async fn fetch_source(&self, spec: &str) -> Result<SourceIndex, PackageError>;

    /// Fetches a relative asset (such as an extracted icon or `.wapk`) from a source.
    async fn fetch_source_asset(
        &self,
        spec: &str,
        relative_or_url: &str,
    ) -> Result<Vec<u8>, PackageError>;

    /// Resolves `pkg_id` from `source_override` (or all configured sources in order), verifies
    /// its SHA-256 digest, and installs it into the package store.
    async fn install_from_source(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
    ) -> Result<PackageManifest, PackageError>;

    /// Like [`install_from_source`](Self::install_from_source), reporting download and install
    /// progress via `on_progress`.
    async fn install_from_source_with_progress(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
        on_progress: ProgressCallback,
    ) -> Result<PackageManifest, PackageError> {
        let _ = on_progress;
        self.install_from_source(pkg_id, source_override).await
    }

    /// Downloads a `.wapk` directly from `url` and installs it.
    async fn install_wapk_url(&self, url: &str) -> Result<PackageManifest, PackageError>;

    /// Installs a `.wapk` file from the local filesystem.
    async fn install_wapk_file(&self, path: &Path) -> Result<PackageManifest, PackageError>;

    /// Installs an in-memory `.wapk` archive.
    async fn install_wapk_bytes(&self, bytes: &[u8]) -> Result<PackageManifest, PackageError>;

    /// Verifies `bytes` against `expected_sha256` and installs the `.wapk` archive.
    async fn install_verified_wapk_bytes(
        &self,
        bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<PackageManifest, PackageError>;

    /// Wraps a bare `.wasm` byte slice into a generated Window package and installs it.
    async fn install_bare_wasm_bytes(
        &self,
        name_hint: &str,
        bytes: &[u8],
    ) -> Result<PackageManifest, PackageError>;

    /// Installs an unpacked package directory (must contain `manifest.toml`).
    async fn install_package_dir(&self, src_dir: &Path) -> Result<PackageManifest, PackageError>;

    /// Uninstalls a package by ID; returns `true` if the package was installed.
    async fn uninstall(&self, pkg_id: &str) -> Result<bool, PackageError>;

    /// Subscribes to revision bumps emitted whenever sources or installed packages change.
    fn subscribe_changes(&self) -> watch::Receiver<u64>;
}

/// Live-revocable capability handle to [`PackageManager`], bound at `/svc/packages.manage`.
#[derive(Clone)]
pub struct PackageManageHandle {
    inner: Arc<dyn PackageManager>,
    token: RevokeToken,
}

impl PackageManageHandle {
    pub fn new(inner: Arc<dyn PackageManager>, token: RevokeToken) -> Self {
        Self { inner, token }
    }

    fn check(&self) -> Result<(), PackageError> {
        if self.token.is_revoked() {
            Err(PackageError::Revoked)
        } else {
            Ok(())
        }
    }

    pub async fn list_sources(&self) -> Result<Vec<String>, PackageError> {
        self.check()?;
        self.inner.list_sources().await
    }

    pub async fn add_source(&self, spec: &str) -> Result<bool, PackageError> {
        self.check()?;
        self.inner.add_source(spec).await
    }

    pub async fn remove_source(&self, spec: &str) -> Result<bool, PackageError> {
        self.check()?;
        self.inner.remove_source(spec).await
    }

    pub async fn fetch_source(&self, spec: &str) -> Result<SourceIndex, PackageError> {
        self.check()?;
        self.inner.fetch_source(spec).await
    }

    pub async fn fetch_source_asset(
        &self,
        spec: &str,
        relative_or_url: &str,
    ) -> Result<Vec<u8>, PackageError> {
        self.check()?;
        self.inner.fetch_source_asset(spec, relative_or_url).await
    }

    pub async fn install_from_source(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
    ) -> Result<PackageManifest, PackageError> {
        self.check()?;
        self.inner
            .install_from_source(pkg_id, source_override)
            .await
    }

    pub async fn install_wapk_url(&self, url: &str) -> Result<PackageManifest, PackageError> {
        self.check()?;
        self.inner.install_wapk_url(url).await
    }

    pub async fn install_wapk_bytes(&self, bytes: &[u8]) -> Result<PackageManifest, PackageError> {
        self.check()?;
        self.inner.install_wapk_bytes(bytes).await
    }

    pub async fn uninstall(&self, pkg_id: &str) -> Result<bool, PackageError> {
        self.check()?;
        self.inner.uninstall(pkg_id).await
    }
}

/// `CapabilityProvider` that grants a revocable [`PackageManageHandle`] at `/svc/packages.manage`.
pub struct PackageManageProvider {
    manager: Arc<dyn PackageManager>,
}

impl PackageManageProvider {
    pub fn new(manager: Arc<dyn PackageManager>) -> Self {
        Self { manager }
    }
}

#[async_trait]
impl CapabilityProvider for PackageManageProvider {
    fn capability(&self) -> &str {
        CAP_PACKAGES_MANAGE
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(PackageManageHandle::new(self.manager.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_PACKAGES_MANAGE), handle)
            .with_revoke(gate))
    }
}

/// Host filesystem + `HttpClient` implementation of [`PackageManager`].
///
/// Owns `<state_root>/sources.json` persistence, static `index.json` / `.wapk` fetching with
/// redirect following, SHA-256 verification, and package directory installation/removal.
pub struct HostPackageManager {
    state_root: PathBuf,
    packages_dir: PathBuf,
    http: Arc<dyn HttpClient>,
    changes_tx: watch::Sender<u64>,
}

impl HostPackageManager {
    pub fn new(
        state_root: impl Into<PathBuf>,
        packages_dir: impl Into<PathBuf>,
        http: Arc<dyn HttpClient>,
    ) -> Self {
        let (changes_tx, _) = watch::channel(0u64);
        Self {
            state_root: state_root.into(),
            packages_dir: packages_dir.into(),
            http,
            changes_tx,
        }
    }

    pub fn state_root(&self) -> &Path {
        &self.state_root
    }

    pub fn packages_dir(&self) -> &Path {
        &self.packages_dir
    }

    fn ensure_packages_dir(&self) -> Result<(), PackageError> {
        fs::create_dir_all(&self.packages_dir).map_err(|e| {
            PackageError::Io(format!(
                "failed to prepare packages directory {}: {e}",
                self.packages_dir.display()
            ))
        })
    }

    fn notify_changed(&self) {
        self.changes_tx.send_modify(|rev| *rev += 1);
    }

    async fn install_from_single_source(
        &self,
        spec: &str,
        pkg_id: &str,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<PackageManifest, PackageError> {
        if let Some(cb) = on_progress {
            cb(InstallProgress::Resolving);
        }
        let index = self.fetch_source(spec).await?;
        let entry = index.resolve_query(pkg_id)?;
        let wapk_bytes = self
            .fetch_source_asset_with_progress(spec, &entry.package, entry.size, on_progress)
            .await?;
        if let Some(cb) = on_progress {
            cb(InstallProgress::Installing);
        }
        self.ensure_packages_dir()?;
        let manifest = install_verified_wapk_bytes_for(
            &wapk_bytes,
            &entry.sha256,
            &entry.id,
            &self.packages_dir,
        )?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn fetch_source_asset_with_progress(
        &self,
        spec: &str,
        relative_or_url: &str,
        size_hint: Option<u64>,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<Vec<u8>, PackageError> {
        if relative_or_url.starts_with("http://") || relative_or_url.starts_with("https://") {
            return http_get_following_redirects_with_progress(
                &*self.http,
                relative_or_url,
                size_hint,
                on_progress,
            )
            .await;
        }
        match resolve_source_location(spec)? {
            PackageSourceLocation::LocalDir(dir) => {
                let path = dir.join(relative_or_url);
                let bytes = fs::read(&path).map_err(|e| {
                    PackageError::Io(format!("failed to read {}: {e}", path.display()))
                })?;
                if let Some(cb) = on_progress {
                    let len = bytes.len() as u64;
                    cb(InstallProgress::Downloading {
                        downloaded: len,
                        total: Some(len),
                    });
                }
                Ok(bytes)
            }
            PackageSourceLocation::Http { base_url, .. } => {
                let url = resolve_relative_url(&base_url, relative_or_url);
                http_get_following_redirects_with_progress(
                    &*self.http,
                    &url,
                    size_hint,
                    on_progress,
                )
                .await
            }
        }
    }

    async fn install_from_sources_inner(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
        on_progress: Option<&ProgressCallback>,
    ) -> Result<PackageManifest, PackageError> {
        let mut sources: Vec<String> = match source_override {
            Some(spec) => vec![spec.to_owned()],
            None => SourcesConfig::load(&self.state_root)?.sources,
        };
        if source_override.is_none()
            && let Some(direct) = direct_source_for_package_id(pkg_id)
            && !sources.iter().any(|s| s == &direct)
        {
            sources.push(direct);
        }
        if sources.is_empty() {
            return Err(PackageError::Io(format!(
                "package `{pkg_id}` cannot be resolved: no package sources configured (add one with `waos source add <url>`, pass `--source`, or use a full package id like `github.com/<owner>/<repo>`)"
            )));
        }
        let mut errors = Vec::new();
        for spec in sources {
            match self
                .install_from_single_source(&spec, pkg_id, on_progress)
                .await
            {
                Ok(manifest) => return Ok(manifest),
                Err(err @ PackageError::Ambiguous { .. }) => return Err(err),
                Err(err) => errors.push(format!("{spec}: {err}")),
            }
        }
        Err(PackageError::NotFound(format!(
            "{pkg_id} ({})",
            errors.join("; ")
        )))
    }
}

#[async_trait]
impl PackageManager for HostPackageManager {
    async fn list_sources(&self) -> Result<Vec<String>, PackageError> {
        Ok(SourcesConfig::load(&self.state_root)?.sources)
    }

    async fn add_source(&self, spec: &str) -> Result<bool, PackageError> {
        let mut cfg = SourcesConfig::load(&self.state_root)?;
        let added = cfg.add(spec.to_owned())?;
        if added {
            cfg.save(&self.state_root)?;
            self.notify_changed();
        }
        Ok(added)
    }

    async fn remove_source(&self, spec: &str) -> Result<bool, PackageError> {
        let mut cfg = SourcesConfig::load(&self.state_root)?;
        let removed = cfg.remove(spec);
        if removed {
            cfg.save(&self.state_root)?;
            self.notify_changed();
        }
        Ok(removed)
    }

    async fn fetch_source(&self, spec: &str) -> Result<SourceIndex, PackageError> {
        let text = match resolve_source_location(spec)? {
            PackageSourceLocation::LocalDir(dir) => {
                let path = dir.join(INDEX_FILE);
                fs::read_to_string(&path).map_err(|e| {
                    PackageError::Io(format!("failed to read {}: {e}", path.display()))
                })?
            }
            PackageSourceLocation::Http { index_url, .. } => {
                let bytes = http_get_following_redirects(&*self.http, &index_url).await?;
                String::from_utf8(bytes).map_err(|e| {
                    PackageError::InvalidManifest(format!("invalid UTF-8 in {index_url}: {e}"))
                })?
            }
        };
        SourceIndex::parse_json(&text)
    }

    async fn fetch_source_asset(
        &self,
        spec: &str,
        relative_or_url: &str,
    ) -> Result<Vec<u8>, PackageError> {
        if relative_or_url.starts_with("http://") || relative_or_url.starts_with("https://") {
            return http_get_following_redirects(&*self.http, relative_or_url).await;
        }
        match resolve_source_location(spec)? {
            PackageSourceLocation::LocalDir(dir) => {
                let path = dir.join(relative_or_url);
                fs::read(&path).map_err(|e| {
                    PackageError::Io(format!("failed to read {}: {e}", path.display()))
                })
            }
            PackageSourceLocation::Http { base_url, .. } => {
                let url = resolve_relative_url(&base_url, relative_or_url);
                http_get_following_redirects(&*self.http, &url).await
            }
        }
    }

    async fn install_from_source(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
    ) -> Result<PackageManifest, PackageError> {
        self.install_from_sources_inner(pkg_id, source_override, None)
            .await
    }

    async fn install_from_source_with_progress(
        &self,
        pkg_id: &str,
        source_override: Option<&str>,
        on_progress: ProgressCallback,
    ) -> Result<PackageManifest, PackageError> {
        self.install_from_sources_inner(pkg_id, source_override, Some(&on_progress))
            .await
    }

    async fn install_wapk_url(&self, url: &str) -> Result<PackageManifest, PackageError> {
        self.ensure_packages_dir()?;
        let bytes = http_get_following_redirects(&*self.http, url).await?;
        let manifest = install_wapk_bytes(&bytes, &self.packages_dir)?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn install_wapk_file(&self, path: &Path) -> Result<PackageManifest, PackageError> {
        self.ensure_packages_dir()?;
        let manifest = install_wapk_file(path, &self.packages_dir)?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn install_wapk_bytes(&self, bytes: &[u8]) -> Result<PackageManifest, PackageError> {
        self.ensure_packages_dir()?;
        let manifest = install_wapk_bytes(bytes, &self.packages_dir)?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn install_verified_wapk_bytes(
        &self,
        bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<PackageManifest, PackageError> {
        self.ensure_packages_dir()?;
        let manifest = install_verified_wapk_bytes(bytes, expected_sha256, &self.packages_dir)?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn install_bare_wasm_bytes(
        &self,
        name_hint: &str,
        bytes: &[u8],
    ) -> Result<PackageManifest, PackageError> {
        self.ensure_packages_dir()?;
        let manifest = install_bare_wasm_bytes(name_hint, bytes, &self.packages_dir)?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn install_package_dir(&self, src_dir: &Path) -> Result<PackageManifest, PackageError> {
        self.ensure_packages_dir()?;
        let manifest = install_package_directory(src_dir, &self.packages_dir)?;
        self.notify_changed();
        Ok(manifest)
    }

    async fn uninstall(&self, pkg_id: &str) -> Result<bool, PackageError> {
        if uninstall_package(pkg_id, &self.packages_dir)? {
            self.notify_changed();
            return Ok(true);
        }
        if pkg_id.contains('/') || pkg_id.contains('.') || !self.packages_dir.is_dir() {
            return Ok(false);
        }
        let host_dir = waos_cap_files::HostDirectory::open(&self.packages_dir)
            .map_err(|e| PackageError::Io(e.to_string()))?;
        let store = crate::DirPackageStore::new(Arc::new(host_dir));
        match resolve_installed_package(&store, pkg_id).await {
            Ok(pkg) => {
                let removed = uninstall_package(&pkg.manifest.id, &self.packages_dir)?;
                if removed {
                    self.notify_changed();
                }
                Ok(removed)
            }
            Err(PackageError::NotFound(_)) => Ok(false),
            Err(err) => Err(err),
        }
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.changes_tx.subscribe()
    }
}

/// Fetches `start_url` via `HttpClient`, following up to `MAX_REDIRECTS` HTTP 3xx redirects
/// (required for `github.com/<owner>/<repo>/releases/latest/download/...` while keeping
/// `HostHttp` itself redirect-free per `wasi:http`).
async fn http_get_following_redirects(
    http: &dyn HttpClient,
    start_url: &str,
) -> Result<Vec<u8>, PackageError> {
    http_get_following_redirects_with_progress(http, start_url, None, None).await
}

async fn http_get_following_redirects_with_progress(
    http: &dyn HttpClient,
    start_url: &str,
    size_hint: Option<u64>,
    on_progress: Option<&ProgressCallback>,
) -> Result<Vec<u8>, PackageError> {
    let mut url = start_url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let mut req = HttpRequest::get(&url)
            .map_err(|e| PackageError::Io(format!("invalid URL `{url}`: {e}")))?;
        req.options = HttpRequestOptions {
            connect_timeout: Some(FETCH_TIMEOUT),
            first_byte_timeout: Some(FETCH_TIMEOUT),
            between_bytes_timeout: Some(FETCH_TIMEOUT),
        };
        let mut resp = http
            .send(req)
            .await
            .map_err(|e| PackageError::Io(format!("failed to fetch {url}: {e}")))?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc_bytes) = resp.headers.get("location").into_iter().next() else {
                return Err(PackageError::Io(format!(
                    "HTTP {} without Location header ({url})",
                    resp.status
                )));
            };
            let loc = String::from_utf8(loc_bytes)
                .map_err(|_| PackageError::Io(format!("invalid Location header ({url})")))?;
            url = resolve_redirect_url(&url, &loc);
            continue;
        }
        if !(200..300).contains(&resp.status) {
            return Err(PackageError::Io(format!("HTTP {} for {url}", resp.status)));
        }
        let header_len = resp
            .headers
            .get("content-length")
            .into_iter()
            .next()
            .and_then(|v| std::str::from_utf8(&v).ok()?.trim().parse::<u64>().ok())
            .filter(|&n| n > 0);
        let total = header_len.or(size_hint);

        let Some(cb) = on_progress else {
            let (bytes, _) = resp
                .body
                .collect()
                .await
                .map_err(|e| PackageError::Io(format!("failed reading {url}: {e}")))?;
            return Ok(bytes);
        };

        cb(InstallProgress::Downloading {
            downloaded: 0,
            total,
        });
        let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(8 * 1024 * 1024) as usize);
        while let Some(chunk) = resp.body.next_chunk().await {
            let chunk =
                chunk.map_err(|e| PackageError::Io(format!("failed reading {url}: {e}")))?;
            bytes.extend_from_slice(&chunk);
            cb(InstallProgress::Downloading {
                downloaded: bytes.len() as u64,
                total,
            });
        }
        return Ok(bytes);
    }
    Err(PackageError::Io(format!(
        "too many redirects for {start_url}"
    )))
}

fn resolve_redirect_url(current: &str, location: &str) -> String {
    if location.starts_with("http://") || location.starts_with("https://") {
        return location.to_owned();
    }
    if let Some(scheme_end) = current.find("://") {
        let after_scheme = &current[scheme_end + 3..];
        let origin_len = after_scheme
            .find('/')
            .map(|i| scheme_end + 3 + i)
            .unwrap_or(current.len());
        let origin = &current[..origin_len];
        if location.starts_with('/') {
            return format!("{origin}{location}");
        }
        let base = current.rsplit_once('/').map(|(b, _)| b).unwrap_or(origin);
        return format!("{base}/{location}");
    }
    location.to_owned()
}

#[cfg(test)]
mod tests {
    use waos_cap_http::{HttpBody, HttpFields, HttpResponse, SimulatedHttp};

    use super::*;
    use crate::Presentation;
    use crate::archive::pack_directory;
    use crate::source::{SourcePackage, sha256_hex};

    #[tokio::test]
    async fn host_package_manager_follows_redirects_verifies_sha256_and_enforces_revocation() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_src = tmp.path().join("pkg-src");
        fs::create_dir_all(pkg_src.join("bin")).unwrap();
        fs::write(
            pkg_src.join("manifest.toml"),
            r#"
id = "github.com/waos-dev/wget"
name = "GNU Wget"
version = "1.25.0"
default = "wget"

[components.wget]
entry = "bin/wget.wasm"
presentation = "terminal"
"#,
        )
        .unwrap();
        fs::write(pkg_src.join("bin/wget.wasm"), b"\0asm\x01\0\0\0").unwrap();
        let wapk_path = tmp.path().join("wget.wapk");
        pack_directory(&pkg_src, &wapk_path).unwrap();
        let wapk_bytes = fs::read(&wapk_path).unwrap();
        let wapk_sha = sha256_hex(&wapk_bytes);

        let index_json = SourceIndex {
            packages: vec![SourcePackage {
                id: "github.com/waos-dev/wget".to_owned(),
                slug: Some("wget".to_owned()),
                name: "GNU Wget".to_owned(),
                version: Some("1.25.0".to_owned()),
                description: None,
                homepage: None,
                repository: None,
                license: None,
                presentation: Presentation::Terminal,
                commands: vec!["wget".to_owned()],
                icon: None,
                package: "wget.wapk".to_owned(),
                size: Some(wapk_bytes.len() as u64),
                sha256: wapk_sha,
            }],
        }
        .to_json_pretty()
        .unwrap();

        let sim = Arc::new(SimulatedHttp::new(move |req| {
            if req.url == "https://github.com/waos-dev/wget/releases/latest/download/index.json" {
                let mut h = HttpFields::new();
                h.append(
                    "location".into(),
                    b"https://objects.example/releases/v1/index.json".to_vec(),
                )
                .unwrap();
                return Ok(HttpResponse::new(
                    302,
                    h.into_immutable(),
                    HttpBody::empty(),
                ));
            }
            if req.url == "https://objects.example/releases/v1/index.json" {
                return Ok(HttpResponse::ok_bytes(index_json.as_bytes().to_vec()));
            }
            if req.url == "https://github.com/waos-dev/wget/releases/latest/download/wget.wapk" {
                return Ok(HttpResponse::ok_bytes(wapk_bytes.clone()));
            }
            Ok(HttpResponse::new(
                404,
                HttpFields::from_host_immutable(Vec::new()),
                HttpBody::empty(),
            ))
        }));

        let state_root = tmp.path().join("state");
        let packages_dir = state_root.join("packages");
        let mgr = Arc::new(HostPackageManager::new(&state_root, &packages_dir, sim));
        let mut changes = mgr.subscribe_changes();

        let gate = RevokeGate::new();
        let handle = PackageManageHandle::new(mgr.clone(), gate.token());

        // Direct Go-style install works even with zero configured sources.
        let direct = handle
            .install_from_source("github.com/waos-dev/wget", None)
            .await
            .unwrap();
        assert_eq!(direct.id, "github.com/waos-dev/wget");
        assert!(
            packages_dir
                .join("github.com/waos-dev/wget/bin/wget.wasm")
                .is_file()
        );
        assert!(handle.uninstall("github.com/waos-dev/wget").await.unwrap());
        assert!(!packages_dir.join("github.com").exists());
        changes.borrow_and_update();

        assert!(handle.add_source("github.com/waos-dev/wget").await.unwrap());
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();

        let manifest = handle.install_from_source("wget", None).await.unwrap();
        assert_eq!(manifest.id, "github.com/waos-dev/wget");
        assert!(
            packages_dir
                .join("github.com/waos-dev/wget/bin/wget.wasm")
                .is_file()
        );
        assert!(changes.has_changed().unwrap());

        assert!(handle.uninstall("github.com/waos-dev/wget").await.unwrap());
        assert!(!packages_dir.join("github.com").exists());

        gate.revoke();
        assert_eq!(handle.list_sources().await, Err(PackageError::Revoked));
    }
}
