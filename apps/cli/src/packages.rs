//! Package installation, uninstall, listing, source registry, and static repository indexing.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use waos_cap_files::HostDirectory;
use waos_cap_packages::{
    DirPackageStore, INDEX_FILE, PackageManifest, PackageSourceLocation, PackageStore,
    Presentation, SourceIndex, WAPK_EXTENSION, build_source_index, install_from_local_source,
    install_package_directory, install_verified_wapk_bytes, install_wapk_bytes, install_wapk_file,
    pack_directory, resolve_relative_url, resolve_source_location, uninstall_package,
};

use crate::args::{InstallConfig, ListConfig, PackConfig, SourceCommand, UninstallConfig};
use crate::{default_packages_dir, default_state_root};

const SOURCES_FILE: &str = "sources.json";

/// Persistent list of configured package source URLs / paths (`~/.waos/sources.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesConfig {
    pub sources: Vec<String>,
}

impl SourcesConfig {
    pub fn load(state_root: &Path) -> Result<Self, String> {
        let path = state_root.join(SOURCES_FILE);
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("failed to parse {}: {e}", path.display()))
    }

    pub fn save(&self, state_root: &Path) -> Result<(), String> {
        fs::create_dir_all(state_root)
            .map_err(|e| format!("failed to create {}: {e}", state_root.display()))?;
        let path = state_root.join(SOURCES_FILE);
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to encode sources: {e}"))?;
        let tmp = state_root.join(format!(".{SOURCES_FILE}.tmp"));
        fs::write(&tmp, format!("{json}\n"))
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to update {}: {e}", path.display())
        })
    }
}

pub fn pack_command(config: PackConfig) -> Result<(), String> {
    let out_path = match config.output {
        Some(path) => path,
        None => {
            let name = config
                .src_dir
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("package");
            PathBuf::from(format!("{name}.{WAPK_EXTENSION}"))
        }
    };
    let manifest = pack_directory(&config.src_dir, &out_path).map_err(|e| e.to_string())?;
    eprintln!(
        "packed `{}` ({}) -> {}",
        manifest.name,
        manifest.id,
        out_path.display()
    );
    Ok(())
}

pub async fn install_command(config: InstallConfig) -> Result<(), String> {
    let state_root = default_state_root();
    let packages_dir = config
        .packages_dir
        .unwrap_or_else(|| default_packages_dir(&state_root));
    fs::create_dir_all(&packages_dir).map_err(|e| {
        format!(
            "failed to prepare packages directory {}: {e}",
            packages_dir.display()
        )
    })?;

    let manifest = if config.source.is_none() && is_http_url(&config.target) {
        download_and_install_wapk_url(&config.target, &packages_dir).await?
    } else if config.source.is_none() && Path::new(&config.target).is_file() {
        install_wapk_file(Path::new(&config.target), &packages_dir).map_err(|e| e.to_string())?
    } else if config.source.is_none() && Path::new(&config.target).is_dir() {
        install_package_directory(Path::new(&config.target), &packages_dir)
            .map_err(|e| e.to_string())?
    } else {
        let sources = match config.source {
            Some(spec) => vec![spec],
            None => SourcesConfig::load(&state_root)?.sources,
        };
        if sources.is_empty() {
            return Err(format!(
                "`{}` is not a local file/directory and no package sources are configured (pass `--source <url|dir>` or run `waos source add <url|dir>`)",
                config.target
            ));
        }
        install_from_sources(&config.target, &sources, &packages_dir).await?
    };

    let version = manifest.version.as_deref().unwrap_or("unversioned");
    eprintln!(
        "installed `{}` ({}, {version}) -> {}",
        manifest.name,
        manifest.id,
        packages_dir.join(&manifest.id).display()
    );
    Ok(())
}

pub fn uninstall_command(config: UninstallConfig) -> Result<(), String> {
    let packages_dir = config
        .packages_dir
        .unwrap_or_else(|| default_packages_dir(&default_state_root()));
    let removed = uninstall_package(&config.id, &packages_dir).map_err(|e| e.to_string())?;
    if removed {
        eprintln!("uninstalled `{}`", config.id);
        Ok(())
    } else {
        Err(format!(
            "package `{}` is not installed in {}",
            config.id,
            packages_dir.display()
        ))
    }
}

pub async fn list_command(config: ListConfig) -> Result<(), String> {
    let packages_dir = config
        .packages_dir
        .unwrap_or_else(|| default_packages_dir(&default_state_root()));
    if !packages_dir.is_dir() {
        println!("No packages installed ({}).", packages_dir.display());
        return Ok(());
    }
    let root = HostDirectory::open(&packages_dir)
        .map_err(|e| format!("failed to open {}: {e}", packages_dir.display()))?;
    let store = DirPackageStore::new(Arc::new(root));
    let mut manifests = store.list().await.map_err(|e| e.to_string())?;
    manifests.sort_by(|a, b| a.id.cmp(&b.id));
    if manifests.is_empty() {
        println!("No packages installed ({}).", packages_dir.display());
        return Ok(());
    }
    for manifest in manifests {
        let kind = if manifest.is_window_app() {
            "window"
        } else {
            "terminal"
        };
        let version = manifest.version.as_deref().unwrap_or("-");
        let mut cmds: Vec<&str> = manifest.components.keys().map(String::as_str).collect();
        cmds.sort();
        let cmd_summary = if cmds.len() <= 4 {
            cmds.join(", ")
        } else {
            format!("{} (+{} more)", cmds[..3].join(", "), cmds.len() - 3)
        };
        println!(
            "{:<16} {:<10} {:<9} {} [{}]",
            manifest.id, version, kind, manifest.name, cmd_summary
        );
    }
    Ok(())
}

pub fn source_command(cmd: SourceCommand) -> Result<(), String> {
    let state_root = default_state_root();
    let mut cfg = SourcesConfig::load(&state_root)?;
    match cmd {
        SourceCommand::List => {
            if cfg.sources.is_empty() {
                println!("No package sources configured.");
            } else {
                for src in &cfg.sources {
                    match resolve_source_location(src) {
                        Ok(PackageSourceLocation::LocalDir(dir)) => {
                            println!("{src}  (local: {})", dir.display());
                        }
                        Ok(PackageSourceLocation::Http { index_url, .. }) => {
                            println!("{src}  ({index_url})");
                        }
                        Err(_) => println!("{src}"),
                    }
                }
            }
            Ok(())
        }
        SourceCommand::Add(spec) => {
            let resolved = resolve_source_location(&spec).map_err(|e| e.to_string())?;
            if !cfg.sources.contains(&spec) {
                cfg.sources.push(spec.clone());
                cfg.save(&state_root)?;
            }
            match resolved {
                PackageSourceLocation::LocalDir(dir) => {
                    eprintln!("added local source `{spec}` ({})", dir.display());
                }
                PackageSourceLocation::Http { index_url, .. } => {
                    eprintln!("added source `{spec}` ({index_url})");
                }
            }
            Ok(())
        }
        SourceCommand::Remove(spec) => {
            let before = cfg.sources.len();
            cfg.sources.retain(|s| s != &spec);
            if cfg.sources.len() == before {
                return Err(format!("source `{spec}` is not configured"));
            }
            cfg.save(&state_root)?;
            eprintln!("removed source `{spec}`");
            Ok(())
        }
    }
}

pub fn repo_index_command(dir: &Path) -> Result<SourceIndex, String> {
    let index = build_source_index(dir).map_err(|e| e.to_string())?;
    eprintln!(
        "indexed {} package(s) -> {}",
        index.packages.len(),
        dir.join(INDEX_FILE).display()
    );
    for pkg in &index.packages {
        let kind = match pkg.presentation {
            Presentation::Window => "window",
            Presentation::Terminal => "terminal",
        };
        eprintln!(
            "  {:<16} {:<10} {:<9} {}",
            pkg.id,
            pkg.version.as_deref().unwrap_or("-"),
            kind,
            pkg.package
        );
    }
    Ok(index)
}

async fn install_from_sources(
    pkg_id: &str,
    sources: &[String],
    packages_dir: &Path,
) -> Result<PackageManifest, String> {
    let client = http_client()?;
    let mut errors = Vec::new();
    for spec in sources {
        let loc = match resolve_source_location(spec) {
            Ok(loc) => loc,
            Err(err) => {
                errors.push(format!("{spec}: {err}"));
                continue;
            }
        };
        match loc {
            PackageSourceLocation::LocalDir(dir) => {
                match install_from_local_source(&dir, pkg_id, packages_dir) {
                    Ok(manifest) => return Ok(manifest),
                    Err(waos_cap_packages::PackageError::NotFound(_)) => continue,
                    Err(err) => errors.push(format!("{spec}: {err}")),
                }
            }
            PackageSourceLocation::Http {
                index_url,
                base_url,
            } => match fetch_and_install_from_http(
                &client,
                &index_url,
                &base_url,
                pkg_id,
                packages_dir,
            )
            .await
            {
                Ok(Some(manifest)) => return Ok(manifest),
                Ok(None) => continue,
                Err(err) => errors.push(format!("{spec}: {err}")),
            },
        }
    }
    if errors.is_empty() {
        Err(format!(
            "package `{pkg_id}` not found in any configured source"
        ))
    } else {
        Err(format!(
            "package `{pkg_id}` not installed ({})",
            errors.join("; ")
        ))
    }
}

async fn fetch_and_install_from_http(
    client: &reqwest::Client,
    index_url: &str,
    base_url: &str,
    pkg_id: &str,
    packages_dir: &Path,
) -> Result<Option<PackageManifest>, String> {
    let resp = client
        .get(index_url)
        .send()
        .await
        .map_err(|e| format!("failed to fetch {index_url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} fetching {index_url}", resp.status()));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("failed to read {index_url}: {e}"))?;
    let index = SourceIndex::parse_json(&text).map_err(|e| e.to_string())?;
    let Some(entry) = index.find(pkg_id) else {
        return Ok(None);
    };
    let pkg_url = resolve_relative_url(base_url, &entry.package);
    eprintln!("downloading {pkg_url}...");
    let pkg_resp = client
        .get(&pkg_url)
        .send()
        .await
        .map_err(|e| format!("failed to download {pkg_url}: {e}"))?;
    if !pkg_resp.status().is_success() {
        return Err(format!("HTTP {} downloading {pkg_url}", pkg_resp.status()));
    }
    let bytes = pkg_resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read {pkg_url}: {e}"))?;
    let manifest = install_verified_wapk_bytes(&bytes, &entry.sha256, packages_dir)
        .map_err(|e| e.to_string())?;
    Ok(Some(manifest))
}

async fn download_and_install_wapk_url(
    url: &str,
    packages_dir: &Path,
) -> Result<PackageManifest, String> {
    let client = http_client()?;
    eprintln!("downloading {url}...");
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("failed to download {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading {url}", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read {url}: {e}"))?;
    install_wapk_bytes(&bytes, packages_dir).map_err(|e| e.to_string())
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("waos/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("failed to initialize HTTP client: {e}"))
}

fn is_http_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}
