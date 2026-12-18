//! Single owner for desktop OS integration (Windows & Linux): single-instance forwarding,
//! per-app shortcut synchronization, per-window OS identity, and Wayland activation tokens.
//!
//! WaOS owns its shortcut and icon namespaces (Windows `Start Menu\Programs\WaOS\`, Linux
//! `dev.waos.app.*.desktop`, and `<state_root>/desktop-icons/`), so reconciliation needs no
//! sidecar manifest: write every wanted entry, then remove every owned file not in the wanted set.
//!
//! On macOS, iOS, and Android, [`Desktop::claim`] returns `None` so callers carry no platform
//! branching or `#[cfg]` noise.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "windows"))]
use std::path::PathBuf;
use std::sync::Arc;

use waft::{App, Entity};
use waft_embedder::{PlatformRef, WindowConfig, WindowRef};
use waos_boot::{AppManager, AppStatus};
use waos_cap_packages::sha256_hex;

use crate::logic::launch::LaunchConfig;
use crate::state::guest_views::GuestViews;
use crate::state::launcher::LauncherState;

/// Prefix shared across Windows `AppUserModelID` and Linux XDG `app_id` / `.desktop` files.
pub const DESKTOP_ID_PREFIX: &str = "dev.waos.app.";

#[cfg(any(target_os = "linux", target_os = "windows"))]
const DEFAULT_INSTANCE_ID: &str = "dev.waos.WaOS";

/// Snapshot of one installed GUI package for desktop shortcut and window identity generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopApp {
    pub app_id: String,
    pub desktop_id: String,
    pub name: String,
    pub icon_png: Option<Arc<[u8]>>,
}

/// Derives a collision-free OS-level desktop app ID (`dev.waos.app.h<32hex>`) shared by Windows
/// `AppUserModelID` and Linux `xdg_toplevel.set_app_id` / `<id>.desktop`.
///
/// The 128-bit SHA-256 digest is fixed-length (46 chars, well under Windows's 128-char cap),
/// starts every dot-separated segment with an ASCII letter (valid FreeDesktop / D-Bus name), and
/// avoids collisions across arbitrary package IDs.
pub fn desktop_id(app_id: &str) -> Option<String> {
    if app_id.is_empty() {
        return None;
    }
    let digest = sha256_hex(app_id.as_bytes());
    Some(format!("{DESKTOP_ID_PREFIX}h{}", &digest[..32]))
}

/// Writes `bytes` to `path` only when the existing file is missing or has different contents.
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

/// Removes every file in `dir` whose filename satisfies `should_remove`.
pub fn prune_files(dir: &Path, should_remove: impl Fn(&OsStr) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if should_remove(&name)
            && let Err(err) = fs::remove_file(entry.path())
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(path = %entry.path().display(), %err, "failed to remove stale desktop entry");
        }
    }
}

/// Handle to secondary launches forwarded to this running desktop instance.
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub struct SecondaryLaunches(waft_single_instance::FirstInstance);

/// Uninhabited handle on platforms where desktop single-instance forwarding is inactive.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub enum SecondaryLaunches {}

/// Owns WaOS's desktop OS integration for the default desktop launcher session.
#[derive(Clone)]
pub struct Desktop {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    exe: PathBuf,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    icons_dir: PathBuf,
}

impl Desktop {
    /// Claims desktop integration for the default desktop launcher (`Launcher` mode without a
    /// custom `--packages` store). Exits immediately when another instance already owns the lock.
    pub fn claim(
        config: &LaunchConfig,
        state_root: &Path,
    ) -> Option<(Self, Option<SecondaryLaunches>)> {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            use crate::logic::launch::LaunchMode;

            if !matches!(config.mode, LaunchMode::Launcher) || config.packages_dir.is_some() {
                return None;
            }
            let secondary = match waft_single_instance::single_instance(DEFAULT_INSTANCE_ID) {
                Ok(waft_single_instance::SingleInstance::First(first)) => {
                    Some(SecondaryLaunches(first))
                }
                Ok(waft_single_instance::SingleInstance::Second) => std::process::exit(0),
                Err(err) => {
                    tracing::warn!(%err, "single-instance claim failed; continuing standalone");
                    None
                }
            };
            let exe = std::env::current_exe().ok()?;
            let desktop = Self {
                exe,
                icons_dir: state_root.join("desktop-icons"),
            };
            Some((desktop, secondary))
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (config, state_root);
            None
        }
    }

    /// Spawns a background task keeping OS launcher entries synchronized with installed packages.
    pub fn keep_entries_synced(&self, manager: Arc<AppManager>, runtime: &tokio::runtime::Handle) {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            let exe = self.exe.clone();
            let icons_dir = self.icons_dir.clone();
            runtime.spawn(async move {
                let mut changes = manager.subscribe_changes();
                if let Err(err) = manager.refresh_packages().await {
                    tracing::warn!("skipping shortcut sync after package discovery error: {err}");
                    return;
                }
                let mut last = snapshot_apps(&manager);
                sync_platform_entries(&icons_dir, &exe, last.clone()).await;
                let _ = changes.borrow_and_update();
                while changes.changed().await.is_ok() {
                    let apps = snapshot_apps(&manager);
                    if apps == last {
                        continue;
                    }
                    sync_platform_entries(&icons_dir, &exe, apps.clone()).await;
                    last = apps;
                }
            });
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (manager, runtime);
        }
    }

    /// Populates OS-specific window identity properties (`AppUserModelID` / Wayland `app_id`)
    /// when `app` is an installed GUI package, plus any queued Wayland `activation_token`.
    pub fn configure_window(
        &self,
        config: &mut WindowConfig,
        app_id: &str,
        app: Option<&AppStatus>,
        activation_token: Option<String>,
    ) {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            let is_package =
                app.is_some_and(|a| matches!(a.entry.source, waos_boot::AppSource::Package { .. }));
            let id = is_package.then(|| desktop_id(app_id)).flatten();

            #[cfg(target_os = "linux")]
            {
                let _ = (&self.exe, &self.icons_dir);
                super::linux::desktop::configure_window(config, id.as_deref(), activation_token);
            }
            #[cfg(target_os = "windows")]
            {
                let _ = activation_token;
                let display_name = app
                    .map(|a| a.entry.name.clone())
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!config.title.is_empty()).then(|| config.title.clone()))
                    .unwrap_or_else(|| app_id.to_owned());
                super::windows::desktop::configure_window(
                    config,
                    app_id,
                    id.as_deref(),
                    &display_name,
                    &self.icons_dir,
                    &self.exe,
                );
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (config, app_id, app, activation_token);
        }
    }

    /// Brings `window` forward, honoring a Wayland `XDG_ACTIVATION_TOKEN` when supplied on Linux.
    pub fn activate_window(
        platform: &PlatformRef,
        window: &WindowRef,
        activation_token: Option<&str>,
    ) {
        #[cfg(target_os = "linux")]
        {
            super::linux::desktop::activate_window(platform, window, activation_token);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (platform, activation_token);
            window.activate();
            super::activate_application();
        }
    }

    /// Listens for secondary launches forwarded by the OS and routes them into the running shell.
    pub fn listen_secondary_launches(
        app: &mut App,
        launches: SecondaryLaunches,
        launcher: Entity<LauncherState>,
        guest_views: Entity<GuestViews>,
    ) {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            let mut stream = launches.0.launches();
            app.spawn(async move |cx| {
                loop {
                    let launch = stream.next_launch().await;
                    let args = launch
                        .arguments
                        .into_iter()
                        .map(|arg| arg.to_string_lossy().into_owned());
                    let open_app = match LaunchConfig::from_args(args) {
                        Ok(cfg) => cfg.open_app,
                        Err(err) => {
                            tracing::warn!(%err, "ignoring invalid arguments from secondary launch");
                            None
                        }
                    };
                    let token = launch.activation_token;
                    cx.update(|app| match open_app {
                        Some(app_id) => {
                            if let Some(token) = token {
                                guest_views.update(app, |g, _| {
                                    g.set_activation_token(app_id.clone(), token);
                                });
                            }
                            launcher.update(app, |s, cx| s.launch_or_focus(app_id, cx));
                        }
                        None => {
                            guest_views.update(app, |g, cx| g.focus_launcher(token.as_deref(), cx));
                        }
                    });
                }
            });
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (app, launcher, guest_views);
            match launches {}
        }
    }

    /// Captures the process's initial `XDG_ACTIVATION_TOKEN` on Linux, if present.
    pub fn initial_activation_token() -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            std::env::var("XDG_ACTIVATION_TOKEN")
                .ok()
                .filter(|s| !s.is_empty())
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn snapshot_apps(manager: &AppManager) -> Vec<DesktopApp> {
    manager
        .apps()
        .into_iter()
        .filter(|app| matches!(app.entry.source, waos_boot::AppSource::Package { .. }))
        .filter_map(|app| {
            let desktop_id = desktop_id(&app.entry.id)?;
            Some(DesktopApp {
                app_id: app.entry.id,
                desktop_id,
                name: app.entry.name,
                icon_png: app.icon_bytes,
            })
        })
        .collect()
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
async fn sync_platform_entries(icons_dir: &Path, exe: &Path, apps: Vec<DesktopApp>) {
    let icons_dir = icons_dir.to_path_buf();
    let exe = exe.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "linux")]
        super::linux::desktop::sync_entries(&icons_dir, &exe, &apps);
        #[cfg(target_os = "windows")]
        super::windows::desktop::sync_entries(&icons_dir, &exe, &apps);
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn desktop_id_is_unique_bounded_and_valid_reverse_dns() {
        assert_eq!(desktop_id(""), None);
        let slash = desktop_id("foo/bar").unwrap();
        let dot = desktop_id("foo.bar").unwrap();
        assert_ne!(slash, dot);
        assert!(slash.starts_with(DESKTOP_ID_PREFIX));
        assert!(slash.len() <= 128);
        assert!(
            slash
                .split('.')
                .all(|seg| !seg.is_empty() && seg.as_bytes()[0].is_ascii_alphabetic())
        );
    }

    #[test]
    fn prune_files_removes_only_matching_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("dev.waos.app.h1.desktop");
        let stale = tmp.path().join("dev.waos.app.h2.desktop");
        let foreign = tmp.path().join("org.other.app.desktop");
        fs::write(&keep, b"a").unwrap();
        fs::write(&stale, b"b").unwrap();
        fs::write(&foreign, b"c").unwrap();

        let wanted: HashSet<OsString> = [OsString::from("dev.waos.app.h1.desktop")]
            .into_iter()
            .collect();
        prune_files(tmp.path(), |name| {
            name.to_str()
                .is_some_and(|s| s.starts_with(DESKTOP_ID_PREFIX) && s.ends_with(".desktop"))
                && !wanted.contains(name)
        });

        assert!(keep.exists());
        assert!(!stale.exists());
        assert!(foreign.exists());
    }
}
