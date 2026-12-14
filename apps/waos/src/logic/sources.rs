//! Package sources, store view-model projection, and the Store's stale-while-revalidate
//! disk cache ([`SourceCache`]).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use waos_cap_packages::{
    InstallProgress, PackageManifest, PackageSourceLocation, Presentation, SourcePackage,
    resolve_source_location, sha256_hex,
};

/// Fetch status of one configured package source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceStatus {
    Loading,
    Ready { package_count: usize },
    Error(String),
}

/// One configured package source entry shown in the Packages sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceEntryModel {
    pub spec: String,
    pub status: SourceStatus,
}

/// Install status of one package in the Packages sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageInstallState {
    Available,
    /// Active install/uninstall (`progress_permille` is `0..=1000` while streaming bytes, or
    /// `None` during indeterminate phases like resolving/verifying/removing).
    Installing {
        progress_permille: Option<u16>,
    },
    Installed {
        updatable: bool,
    },
}

/// Converts a raw [`InstallProgress`] snapshot into a display permille (`0..=1000`), returning
/// `None` for indeterminate phases.
pub fn progress_to_permille(progress: Option<InstallProgress>) -> Option<u16> {
    match progress? {
        InstallProgress::Downloading {
            downloaded,
            total: Some(total),
        } if total > 0 => {
            let scaled = (u128::from(downloaded) * 1000) / u128::from(total);
            Some(scaled.min(1000) as u16)
        }
        InstallProgress::Resolving
        | InstallProgress::Downloading { .. }
        | InstallProgress::Installing => None,
    }
}

/// One resolved package row combining remote source metadata and local install state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorePackageModel {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub installed_version: Option<String>,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub presentation: Presentation,
    pub commands: Vec<String>,
    pub dependencies: Vec<String>,
    pub size: Option<u64>,
    pub icon_bytes: Option<Arc<[u8]>>,
    /// Source specifier providing this package (`None` for locally-installed-only packages).
    pub source_spec: Option<String>,
    /// Resolved `.wapk` URL or relative path inside the source (`None` if local-only).
    pub package_ref: Option<String>,
    pub sha256: Option<String>,
    pub state: PackageInstallState,
}

impl StorePackageModel {
    pub fn is_installed(&self) -> bool {
        matches!(self.state, PackageInstallState::Installed { .. })
    }
}

/// Complete view model rendered by the Packages / Sources screens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreModel {
    pub refreshing: bool,
    pub sources: Vec<SourceEntryModel>,
    pub packages: Vec<StorePackageModel>,
    pub error: Option<String>,
}

/// Raw fetched snapshot of one configured source used as input to [`project_store`].
#[derive(Clone, Debug)]
pub struct FetchedSource {
    pub spec: String,
    pub status: SourceStatus,
    pub packages: Vec<SourcePackage>,
}

/// How long a started refresh keeps the catalog fresh; `ensure_loaded` revalidates after it.
pub const CATALOG_FRESH_FOR: Duration = Duration::from_secs(60);

/// `true` while a refresh started at `last_refresh` is younger than [`CATALOG_FRESH_FOR`];
/// `None` (never refreshed, or hydrated from disk) is stale.
pub fn catalog_is_fresh(last_refresh: Option<Instant>, now: Instant) -> bool {
    last_refresh.is_some_and(|at| now.saturating_duration_since(at) < CATALOG_FRESH_FOR)
}

/// Rebuilds `previous` in `specs` order, each `Loading`; a still-configured source keeps its
/// packages so the catalog stays on screen while it revalidates.
pub fn revalidating_sources(previous: Vec<FetchedSource>, specs: &[String]) -> Vec<FetchedSource> {
    let mut previous_packages: HashMap<String, Vec<SourcePackage>> = previous
        .into_iter()
        .map(|src| (src.spec, src.packages))
        .collect();
    specs
        .iter()
        .map(|spec| FetchedSource {
            spec: spec.clone(),
            status: SourceStatus::Loading,
            packages: previous_packages.remove(spec).unwrap_or_default(),
        })
        .collect()
}

/// One remote icon to resolve: `icon_ref` as the source index names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconRequest {
    pub pkg_id: String,
    pub version: Option<String>,
    pub icon_ref: String,
}

/// Icon requests of every package in `packages` that names an icon.
pub fn icon_requests(packages: &[SourcePackage]) -> Vec<IconRequest> {
    packages
        .iter()
        .filter_map(|pkg| {
            Some(IconRequest {
                pkg_id: pkg.id.clone(),
                version: pkg.version.clone(),
                icon_ref: pkg.icon.clone()?,
            })
        })
        .collect()
}

const CATALOG_FILE: &str = "catalog.json";
const ICONS_DIR: &str = "icons";

/// Disk half of the Store's stale-while-revalidate cache: the last fetched index of each
/// configured source (`catalog.json`) and each remote icon (`icons/<sha256>`), under one directory.
///
/// Invariant: every write lands in a unique temporary file renamed over its target, so a reader
/// sees the old or the new file, never a torn one. An icon is keyed by
/// `(pkg_id, version, icon_ref)`: a release that reuses an icon file name still refreshes it.
#[derive(Debug)]
pub struct SourceCache {
    dir: PathBuf,
}

impl SourceCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Sources saved by the last [`save_catalog`](Self::save_catalog), in configured order, each
    /// `Ready`; empty when nothing is cached or the file is unreadable.
    pub fn load_catalog(&self) -> Vec<FetchedSource> {
        let Ok(bytes) = fs::read(self.dir.join(CATALOG_FILE)) else {
            return Vec::new();
        };
        let entries: Vec<(String, Vec<SourcePackage>)> =
            serde_json::from_slice(&bytes).unwrap_or_default();
        entries
            .into_iter()
            .map(|(spec, packages)| FetchedSource {
                spec,
                status: SourceStatus::Ready {
                    package_count: packages.len(),
                },
                packages,
            })
            .collect()
    }

    /// Replaces the cached catalog with `sources`' packages, as `[[spec, [package…]]…]`.
    pub fn save_catalog(&self, sources: &[FetchedSource]) -> io::Result<()> {
        let entries: Vec<(&str, &[SourcePackage])> = sources
            .iter()
            .map(|src| (src.spec.as_str(), src.packages.as_slice()))
            .collect();
        let bytes = serde_json::to_vec(&entries).map_err(io::Error::other)?;
        write_atomically(&self.dir.join(CATALOG_FILE), &bytes)
    }

    pub fn load_icon(&self, request: &IconRequest) -> Option<Arc<[u8]>> {
        fs::read(self.icon_path(request)).ok().map(Arc::from)
    }

    pub fn save_icon(&self, request: &IconRequest, bytes: &[u8]) -> io::Result<()> {
        write_atomically(&self.icon_path(request), bytes)
    }

    /// Cached icons of every package in `sources`, keyed by package id.
    pub fn load_icons(&self, sources: &[FetchedSource]) -> HashMap<String, Arc<[u8]>> {
        sources
            .iter()
            .flat_map(|src| icon_requests(&src.packages))
            .filter_map(|request| {
                let bytes = self.load_icon(&request)?;
                Some((request.pkg_id, bytes))
            })
            .collect()
    }

    fn icon_path(&self, request: &IconRequest) -> PathBuf {
        let key = format!(
            "{}\n{}\n{}",
            request.pkg_id,
            request.version.as_deref().unwrap_or_default(),
            request.icon_ref
        );
        self.dir.join(ICONS_DIR).join(sha256_hex(key.as_bytes()))
    }
}

/// Writes `bytes` to a unique sibling temporary file, then renames it over `path`.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("cache path has no parent directory"))?;
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::other("cache path has no file name"))?
        .to_string_lossy();
    let temp_id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{file_name}.{}.{temp_id}.tmp", std::process::id()));
    fs::write(&temp, bytes)?;
    fs::rename(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Projects configured sources, installed package manifests, cached icons, and active installs
/// into a deterministic [`StoreModel`].
pub fn project_store(
    fetched_sources: &[FetchedSource],
    installed: &[PackageManifest],
    installed_icons: &HashMap<String, Arc<[u8]>>,
    remote_icons: &HashMap<String, Arc<[u8]>>,
    installing: &HashMap<String, Option<InstallProgress>>,
    error: Option<String>,
) -> StoreModel {
    let installed_map: HashMap<&str, &PackageManifest> =
        installed.iter().map(|m| (m.id.as_str(), m)).collect();

    let mut refreshing = false;
    let mut sources = Vec::with_capacity(fetched_sources.len());
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut packages = Vec::new();

    for src in fetched_sources {
        if matches!(src.status, SourceStatus::Loading) {
            refreshing = true;
        }
        sources.push(SourceEntryModel {
            spec: src.spec.clone(),
            status: src.status.clone(),
        });
        for pkg in &src.packages {
            if !seen_ids.insert(pkg.id.clone()) {
                continue;
            }
            let local = installed_map.get(pkg.id.as_str()).copied();
            let state = if let Some(&progress) = installing.get(&pkg.id) {
                PackageInstallState::Installing {
                    progress_permille: progress_to_permille(progress),
                }
            } else if let Some(local_manifest) = local {
                let updatable = matches!(
                    (&pkg.version, &local_manifest.version),
                    (Some(remote_v), Some(local_v)) if remote_v != local_v
                ) || (pkg.version.is_some() && local_manifest.version.is_none());
                PackageInstallState::Installed { updatable }
            } else {
                PackageInstallState::Available
            };

            let icon_bytes = remote_icons
                .get(&pkg.id)
                .cloned()
                .or_else(|| installed_icons.get(&pkg.id).cloned());

            packages.push(StorePackageModel {
                id: pkg.id.clone(),
                name: pkg.name.clone(),
                version: pkg.version.clone(),
                installed_version: local.and_then(|m| m.version.clone()),
                description: pkg.description.clone(),
                homepage: pkg
                    .homepage
                    .clone()
                    .or_else(|| local.and_then(|m| m.homepage.clone())),
                repository: pkg
                    .repository
                    .clone()
                    .or_else(|| local.and_then(|m| m.repository.clone())),
                license: pkg
                    .license
                    .clone()
                    .or_else(|| local.and_then(|m| m.license.clone())),
                presentation: pkg.presentation,
                commands: if !pkg.commands.is_empty() {
                    pkg.commands.clone()
                } else {
                    local.map(|m| m.command_names()).unwrap_or_default()
                },
                dependencies: if !pkg.dependencies.is_empty() {
                    pkg.dependencies.clone()
                } else {
                    local.map(|m| m.dependencies.clone()).unwrap_or_default()
                },
                size: pkg.size,
                icon_bytes,
                source_spec: Some(src.spec.clone()),
                package_ref: Some(pkg.package.clone()),
                sha256: Some(pkg.sha256.clone()),
                state,
            });
        }
    }

    // Include installed packages not present in any configured source (e.g. CLI tools or
    // manually imported .wapk files) so users can inspect and remove them on mobile too.
    for manifest in installed {
        if !seen_ids.insert(manifest.id.clone()) {
            continue;
        }
        let presentation = if manifest.is_window_app() {
            Presentation::Window
        } else {
            Presentation::Terminal
        };
        let state = if let Some(&progress) = installing.get(&manifest.id) {
            PackageInstallState::Installing {
                progress_permille: progress_to_permille(progress),
            }
        } else {
            PackageInstallState::Installed { updatable: false }
        };
        packages.push(StorePackageModel {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            installed_version: manifest.version.clone(),
            description: manifest.description.clone(),
            homepage: manifest.homepage.clone(),
            repository: manifest.repository.clone(),
            license: manifest.license.clone(),
            presentation,
            commands: manifest.command_names(),
            dependencies: manifest.dependencies.clone(),
            size: None,
            icon_bytes: installed_icons.get(&manifest.id).cloned(),
            source_spec: None,
            package_ref: None,
            sha256: None,
            state,
        });
    }

    // Window apps first, then terminal tools; alphabetically within each group.
    packages.sort_by(|a, b| {
        let a_rank = usize::from(a.presentation != Presentation::Window);
        let b_rank = usize::from(b.presentation != Presentation::Window);
        a_rank
            .cmp(&b_rank)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    StoreModel {
        refreshing,
        sources,
        packages,
        error,
    }
}

/// Filters packages to installed (or actively installing) entries matching `query`.
pub fn filter_installed_packages(
    packages: &[StorePackageModel],
    query: &str,
) -> Vec<StorePackageModel> {
    let installed: Vec<StorePackageModel> = packages
        .iter()
        .filter(|pkg| {
            matches!(
                pkg.state,
                PackageInstallState::Installed { .. } | PackageInstallState::Installing { .. }
            )
        })
        .cloned()
        .collect();
    filter_store_packages(&installed, query)
}

/// Counts installed packages that have a newer version available from a configured source.
pub fn updatable_count(packages: &[StorePackageModel]) -> usize {
    packages
        .iter()
        .filter(|pkg| {
            matches!(
                pkg.state,
                PackageInstallState::Installed { updatable: true }
            )
        })
        .count()
}

/// Formats a byte size cleanly for package detail views (e.g. `7.3 MB`, `320 KB`).
pub fn format_package_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Filters packages by case-insensitive substring match across name, ID, and description.
pub fn filter_store_packages(
    packages: &[StorePackageModel],
    query: &str,
) -> Vec<StorePackageModel> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return packages.to_vec();
    }
    packages
        .iter()
        .filter(|pkg| {
            pkg.name.to_ascii_lowercase().contains(&needle)
                || pkg.id.to_ascii_lowercase().contains(&needle)
                || pkg
                    .description
                    .as_deref()
                    .is_some_and(|d| d.to_ascii_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

/// Splits packages into `(window_apps, command_line_tools)`.
pub fn split_by_presentation(
    packages: &[StorePackageModel],
) -> (Vec<&StorePackageModel>, Vec<&StorePackageModel>) {
    let mut apps = Vec::new();
    let mut tools = Vec::new();
    for pkg in packages {
        match pkg.presentation {
            Presentation::Window => apps.push(pkg),
            Presentation::Terminal => tools.push(pkg),
        }
    }
    (apps, tools)
}

/// Coarse origin category of a configured package source for UI presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Local,
    Lan,
    GitHub,
    Web,
}

/// Human-friendly title, kind label, and category for a configured package source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDisplay {
    pub title: String,
    pub kind_label: String,
    pub kind: SourceKind,
}

/// Formats a raw source specifier into a clean user-facing title and origin label.
pub fn describe_source(spec: &str) -> SourceDisplay {
    let trimmed = spec.trim();
    if let Some(repo) = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
    {
        let clean = repo.trim_end_matches('/');
        if clean.split('/').count() == 2 {
            return SourceDisplay {
                title: clean.to_owned(),
                kind_label: "GitHub Releases".to_owned(),
                kind: SourceKind::GitHub,
            };
        }
    }

    match resolve_source_location(trimmed) {
        Ok(PackageSourceLocation::LocalDir(dir)) => {
            let title = dir
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| dir.display().to_string());
            SourceDisplay {
                title,
                kind_label: dir.display().to_string(),
                kind: SourceKind::Local,
            }
        }
        Ok(PackageSourceLocation::Http { index_url, .. }) => {
            let is_http = index_url.starts_with("http://");
            let stripped = trimmed
                .strip_prefix("https://")
                .or_else(|| trimmed.strip_prefix("http://"))
                .unwrap_or(trimmed)
                .trim_end_matches('/');
            let kind = if is_http {
                SourceKind::Lan
            } else {
                SourceKind::Web
            };
            let kind_label = if is_http {
                "Local Network"
            } else {
                "HTTPS Source"
            };
            SourceDisplay {
                title: stripped.to_owned(),
                kind_label: kind_label.to_owned(),
                kind,
            }
        }
        Err(_) => SourceDisplay {
            title: trimmed.to_owned(),
            kind_label: "Source".to_owned(),
            kind: SourceKind::Web,
        },
    }
}

/// Concise single-line subtitle for a package row (version + description, or fallback kind).
pub fn package_subtitle(pkg: &StorePackageModel) -> String {
    let ver = pkg
        .version
        .as_deref()
        .or(pkg.installed_version.as_deref())
        .map(|v| format!("v{v}"));
    let desc = pkg
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (ver, desc) {
        (Some(v), Some(d)) => format!("{v} · {d}"),
        (Some(v), None) => v,
        (None, Some(d)) => d.to_owned(),
        (None, None) => pkg.id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use waos_cap_packages::ComponentSpec;

    use super::*;

    fn manifest(id: &str, name: &str, version: Option<&str>, window: bool) -> PackageManifest {
        let mut components = BTreeMap::new();
        components.insert(
            "main".to_owned(),
            ComponentSpec {
                entry: format!("bin/{id}.wasm"),
                runner: "wasm".to_owned(),
                presentation: if window {
                    Presentation::Window
                } else {
                    Presentation::Terminal
                },
            },
        );
        PackageManifest {
            id: id.to_owned(),
            slug: None,
            name: name.to_owned(),
            version: version.map(str::to_owned),
            description: None,
            homepage: None,
            repository: None,
            license: None,
            icon: None,
            default: Some("main".to_owned()),
            dependencies: Vec::new(),
            components,
        }
    }

    fn source_pkg(id: &str, name: &str, version: Option<&str>, window: bool) -> SourcePackage {
        SourcePackage {
            id: id.to_owned(),
            slug: None,
            name: name.to_owned(),
            version: version.map(str::to_owned),
            description: None,
            homepage: None,
            repository: None,
            license: None,
            presentation: if window {
                Presentation::Window
            } else {
                Presentation::Terminal
            },
            commands: Vec::new(),
            dependencies: Vec::new(),
            icon: None,
            package: format!("{id}.wapk"),
            size: None,
            sha256: "0".repeat(64),
        }
    }

    #[test]
    fn projects_available_installed_updatable_and_local_only_packages() {
        let sources = vec![FetchedSource {
            spec: "192.168.1.5:8080".to_owned(),
            status: SourceStatus::Ready { package_count: 3 },
            packages: vec![
                source_pkg("zed", "Zed", Some("0.2.0"), true),
                source_pkg("wget", "Wget", Some("1.0.0"), false),
                source_pkg("brush", "Brush", None, false),
            ],
        }];
        let installed = vec![
            manifest("zed", "Zed", Some("0.1.0"), true),
            manifest("brush", "Brush", None, false),
            manifest("coreutils", "Coreutils", Some("0.1.0"), false),
        ];
        let mut installing = HashMap::new();
        installing.insert(
            "wget".to_owned(),
            Some(InstallProgress::Downloading {
                downloaded: 250,
                total: Some(1000),
            }),
        );

        let model = project_store(
            &sources,
            &installed,
            &HashMap::new(),
            &HashMap::new(),
            &installing,
            None,
        );

        assert!(!model.refreshing);
        assert_eq!(updatable_count(&model.packages), 1);
        assert_eq!(filter_installed_packages(&model.packages, "").len(), 4);
        // Window apps come first, then terminal tools sorted by name.
        let ids: Vec<&str> = model.packages.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["zed", "brush", "coreutils", "wget"]);

        assert_eq!(
            model.packages[0].state,
            PackageInstallState::Installed { updatable: true }
        );
        assert_eq!(
            model.packages[1].state,
            PackageInstallState::Installed { updatable: false }
        );
        assert_eq!(model.packages[2].source_spec, None);
        assert_eq!(
            model.packages[3].state,
            PackageInstallState::Installing {
                progress_permille: Some(250),
            }
        );

        assert_eq!(filter_store_packages(&model.packages, "wg").len(), 1);
        let (apps, tools) = split_by_presentation(&model.packages);
        assert_eq!(apps.len(), 1);
        assert_eq!(tools.len(), 3);
    }

    #[test]
    fn describes_github_lan_web_and_local_sources_cleanly() {
        let gh = describe_source("github.com/waos-dev/zed");
        assert_eq!(gh.title, "waos-dev/zed");
        assert_eq!(gh.kind, SourceKind::GitHub);

        let lan = describe_source("192.168.1.42:8080");
        assert_eq!(lan.title, "192.168.1.42:8080");
        assert_eq!(lan.kind, SourceKind::Lan);

        let web = describe_source("list.waos.app");
        assert_eq!(web.title, "list.waos.app");
        assert_eq!(web.kind, SourceKind::Web);

        let local = describe_source("file:///tmp/my-repo");
        assert_eq!(local.title, "my-repo");
        assert_eq!(local.kind, SourceKind::Local);
    }

    fn fetched(spec: &str, status: SourceStatus, packages: Vec<SourcePackage>) -> FetchedSource {
        FetchedSource {
            spec: spec.to_owned(),
            status,
            packages,
        }
    }

    fn with_icon(mut pkg: SourcePackage, icon_ref: &str) -> SourcePackage {
        pkg.icon = Some(icon_ref.to_owned());
        pkg
    }

    #[test]
    fn catalog_is_fresh_only_within_the_fresh_period_of_a_started_refresh() {
        let started = Instant::now();
        assert!(!catalog_is_fresh(None, started));
        assert!(catalog_is_fresh(Some(started), started));
        assert!(!catalog_is_fresh(
            Some(started),
            started + CATALOG_FRESH_FOR
        ));
    }

    #[test]
    fn revalidating_sources_keeps_stale_packages_in_configured_order() {
        let previous = vec![
            fetched(
                "a",
                SourceStatus::Ready { package_count: 1 },
                vec![source_pkg("zed", "Zed", None, true)],
            ),
            fetched(
                "gone",
                SourceStatus::Error("offline".to_owned()),
                vec![source_pkg("old", "Old", None, false)],
            ),
        ];

        let next = revalidating_sources(previous, &["new".to_owned(), "a".to_owned()]);

        let specs: Vec<&str> = next.iter().map(|s| s.spec.as_str()).collect();
        assert_eq!(specs, vec!["new", "a"]);
        assert!(next.iter().all(|s| s.status == SourceStatus::Loading));
        assert!(next[0].packages.is_empty());
        assert_eq!(next[1].packages[0].id, "zed");
    }

    #[test]
    fn source_cache_round_trips_the_catalog_as_ready_sources() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = SourceCache::new(dir.path().join("store-cache"));
        let sources = vec![
            fetched(
                "b",
                SourceStatus::Loading,
                vec![source_pkg("wget", "Wget", Some("1.0.0"), false)],
            ),
            fetched("a", SourceStatus::Error("offline".to_owned()), Vec::new()),
        ];

        cache.save_catalog(&sources).expect("save catalog");
        let loaded = cache.load_catalog();

        let specs: Vec<&str> = loaded.iter().map(|s| s.spec.as_str()).collect();
        assert_eq!(specs, vec!["b", "a"]);
        assert_eq!(loaded[0].status, SourceStatus::Ready { package_count: 1 });
        assert_eq!(loaded[0].packages, sources[0].packages);
    }

    #[test]
    fn source_cache_without_a_catalog_loads_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = SourceCache::new(dir.path().to_path_buf());
        assert!(cache.load_catalog().is_empty());
    }

    #[test]
    fn source_cache_keys_icons_by_package_version_and_icon_ref() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = SourceCache::new(dir.path().to_path_buf());
        let pkg = with_icon(source_pkg("zed", "Zed", Some("0.2.0"), true), "zed.png");
        let request = icon_requests(std::slice::from_ref(&pkg)).remove(0);

        cache.save_icon(&request, b"png").expect("save icon");

        assert_eq!(cache.load_icon(&request).as_deref(), Some(&b"png"[..]));
        let next_release = IconRequest {
            version: Some("0.3.0".to_owned()),
            ..request
        };
        assert_eq!(cache.load_icon(&next_release), None);
    }

    #[test]
    fn source_cache_hydrates_icons_of_cached_packages_by_id() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = SourceCache::new(dir.path().to_path_buf());
        let sources = vec![fetched(
            "a",
            SourceStatus::Ready { package_count: 2 },
            vec![
                with_icon(source_pkg("zed", "Zed", None, true), "zed.png"),
                source_pkg("wget", "Wget", None, false),
            ],
        )];
        let request = icon_requests(&sources[0].packages).remove(0);
        cache.save_icon(&request, b"png").expect("save icon");

        let icons = cache.load_icons(&sources);

        assert_eq!(icons.len(), 1);
        assert_eq!(icons.get("zed").map(|b| &b[..]), Some(&b"png"[..]));
    }
}
