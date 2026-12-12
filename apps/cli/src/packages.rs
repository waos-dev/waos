//! Thin CLI frontend over `waos-cap-packages` (`HostPackageManager`, `pack_directory`,
//! `build_source_index`, and `DirPackageStore`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use waos_cap_files::HostDirectory;
use waos_cap_http::HostHttp;
use waos_cap_packages::{
    DEFAULT_OFFICIAL_SOURCE, DirPackageStore, HostPackageManager, INDEX_FILE, PackageManager,
    PackageSourceLocation, PackageStore, Presentation, SourceIndex, SourcesConfig, WAPK_EXTENSION,
    build_source_index, pack_directory, resolve_source_location,
};

use crate::args::{InstallConfig, ListConfig, PackConfig, SourceCommand, UninstallConfig};
use crate::{default_packages_dir, default_state_root};

fn make_package_manager(packages_dir: Option<PathBuf>) -> HostPackageManager {
    let state_root = default_state_root();
    let _ = SourcesConfig::seed_default_if_missing(&state_root, &[DEFAULT_OFFICIAL_SOURCE]);
    let packages_dir = packages_dir.unwrap_or_else(|| default_packages_dir(&state_root));
    HostPackageManager::new(state_root, packages_dir, Arc::new(HostHttp::new()))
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
    let manager = make_package_manager(config.packages_dir);
    let target_path = Path::new(&config.target);

    let explicit_local = is_explicit_local_path(&config.target);
    let is_local_wapk = target_path.is_file()
        && (explicit_local
            || target_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case(WAPK_EXTENSION)));
    let is_local_pkg_dir =
        target_path.is_dir() && (explicit_local || target_path.join("manifest.toml").is_file());

    let manifest = if config.source.is_none() && is_http_url(&config.target) {
        manager
            .install_wapk_url(&config.target)
            .await
            .map_err(|e| e.to_string())?
    } else if config.source.is_none() && is_local_wapk {
        manager
            .install_wapk_file(target_path)
            .await
            .map_err(|e| e.to_string())?
    } else if config.source.is_none() && is_local_pkg_dir {
        manager
            .install_package_dir(target_path)
            .await
            .map_err(|e| e.to_string())?
    } else {
        manager
            .install_from_source(&config.target, config.source.as_deref())
            .await
            .map_err(|e| e.to_string())?
    };

    let ver = manifest.version.as_deref().unwrap_or("unversioned");
    eprintln!(
        "installed `{}` ({}, {ver}) -> {}",
        manifest.name,
        manifest.id,
        manager.packages_dir().join(&manifest.id).display()
    );
    Ok(())
}

pub async fn uninstall_command(config: UninstallConfig) -> Result<(), String> {
    let manager = make_package_manager(config.packages_dir);
    if manager
        .uninstall(&config.id)
        .await
        .map_err(|e| e.to_string())?
    {
        eprintln!("uninstalled `{}`", config.id);
        Ok(())
    } else {
        Err(format!(
            "package `{}` is not installed in {}",
            config.id,
            manager.packages_dir().display()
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

pub async fn source_command(cmd: SourceCommand) -> Result<(), String> {
    let manager = make_package_manager(None);
    match cmd {
        SourceCommand::List => {
            let sources = manager.list_sources().await.map_err(|e| e.to_string())?;
            if sources.is_empty() {
                println!("No package sources configured.");
            } else {
                for src in &sources {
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
            manager.add_source(&spec).await.map_err(|e| e.to_string())?;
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
            if !manager
                .remove_source(&spec)
                .await
                .map_err(|e| e.to_string())?
            {
                return Err(format!("source `{spec}` is not configured"));
            }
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
        let ver = pkg.version.as_deref().unwrap_or("-");
        eprintln!("  {:<16} {:<10} {:<9} {}", pkg.id, ver, kind, pkg.package);
    }
    Ok(index)
}

fn is_http_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn is_explicit_local_path(s: &str) -> bool {
    s == "."
        || s == ".."
        || s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with('\\')
}
