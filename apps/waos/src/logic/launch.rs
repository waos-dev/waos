//! Launch-mode classification, `clap`-driven CLI flag parsing, and persistent state-root rules.

use std::path::{Path, PathBuf};

use clap::{Parser, ValueEnum};

use crate::host::ViewEmulation;
use crate::logic::placement::LaunchContainer;

/// Tri-state override value (`true`, `false`, or `auto` to follow host state).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum TriState {
    True,
    False,
    Auto,
}

impl TriState {
    pub fn into_override(self) -> Option<bool> {
        match self {
            Self::True => Some(true),
            Self::False => Some(false),
            Self::Auto => None,
        }
    }
}

/// Parsed startup configuration for `waos-app`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchConfig {
    pub mode: LaunchMode,
    /// Optional `--packages <dir>` override for the system package store.
    pub packages_dir: Option<PathBuf>,
    /// Optional `--open <app_id>` to immediately launch an installed app after the shell mounts.
    pub open_app: Option<String>,
    /// Container mode for mobile / `--phone` shells (`Window` = Android multi-task, `Tab` = Deck).
    pub phone_container: LaunchContainer,
    /// Initial per-view emulation overrides applied to newly opened guest views.
    pub emulation: ViewEmulation,
}

/// What a desktop invocation of `waos-app` runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchMode {
    /// Open the multi-app desktop Launcher shell (independent OS windows for apps).
    Launcher,
    /// Open the phone-sized Safari-style Deck shell (all apps hosted in embedded tabs).
    Phone,
    /// Run a single `.wasm` component directly and quit when it exits.
    Direct { target: String, app_id: String },
}

#[derive(Debug, Parser)]
#[command(name = "waos", no_binary_name = true, disable_help_flag = true)]
struct DesktopLaunchArgs {
    /// Launch the phone-sized Deck shell preview.
    #[arg(long)]
    phone: bool,

    /// Host mobile apps inside embedded Safari-style Deck tabs.
    #[arg(long, conflicts_with = "multi_task")]
    tabs: bool,

    /// Host mobile apps in independent OS windows / Android multi-task activities.
    #[arg(long)]
    multi_task: bool,

    /// Override installed packages directory (default: ~/.waos/packages).
    #[arg(long, value_name = "DIR", value_parser = non_empty_path)]
    packages: Option<PathBuf>,

    /// Immediately open an installed app after mounting the shell.
    #[arg(long, value_name = "APP", value_parser = non_empty_string)]
    open: Option<String>,

    /// Ignore physical user pointer/key/IME input on newly opened guest views (shows an Unlock pill).
    #[arg(long)]
    ignore_input: bool,

    /// Override guest focus state (`true`, `false`, or `auto`).
    #[arg(long, value_enum, value_name = "STATE")]
    focus: Option<TriState>,

    /// Override guest visibility/occlusion gating (`true`, `false`, or `auto`).
    #[arg(long, value_enum, value_name = "STATE")]
    in_sight: Option<TriState>,

    /// Optional `.wasm` component to run directly (or legacy `phone` subcommand).
    #[arg(value_name = "APP.WASM")]
    target: Option<String>,
}

fn non_empty_string(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        Err("value cannot be empty".to_owned())
    } else {
        Ok(raw.to_owned())
    }
}

fn non_empty_path(raw: &str) -> Result<PathBuf, String> {
    non_empty_string(raw).map(PathBuf::from)
}

impl LaunchConfig {
    /// Default configuration on mobile hosts (iOS / Android), where OS launch arguments may
    /// include unknown system flags (such as `-AppleLanguages`).
    pub fn from_mobile_args(
        args: impl IntoIterator<Item = String>,
        default_container: LaunchContainer,
    ) -> Self {
        let mut iter = args.into_iter();
        let mut open_app = None;
        let mut phone_container = default_container;
        let mut emulation = ViewEmulation::default();
        while let Some(arg) = iter.next() {
            if arg == "--open" {
                if let Some(id) = iter.next()
                    && !id.is_empty()
                {
                    open_app = Some(id);
                }
            } else if let Some(id) = arg.strip_prefix("--open=")
                && !id.is_empty()
            {
                open_app = Some(id.to_owned());
            } else if arg == "--tabs" {
                phone_container = LaunchContainer::Tab;
            } else if arg == "--multi-task" {
                phone_container = LaunchContainer::Window;
            } else if arg == "--ignore-input" {
                emulation.ignore_physical_input = true;
            } else if arg == "--focus"
                && let Some(val) = iter.next()
                && let Ok(parsed) = TriState::from_str(&val, true)
            {
                emulation.focus_override = parsed.into_override();
            } else if arg == "--in-sight"
                && let Some(val) = iter.next()
                && let Ok(parsed) = TriState::from_str(&val, true)
            {
                emulation.in_sight_override = parsed.into_override();
            }
        }
        Self {
            mode: LaunchMode::Phone,
            packages_dir: None,
            open_app,
            phone_container,
            emulation,
        }
    }

    /// Parses desktop command-line arguments (excluding argv[0]) via `clap`.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut parsed = DesktopLaunchArgs::try_parse_from(args).map_err(|e| e.to_string())?;

        // Preserve legacy `waos phone` shorthand alongside `waos --phone`.
        if !parsed.phone && parsed.target.as_deref() == Some("phone") {
            parsed.phone = true;
            parsed.target = None;
        }

        if parsed.phone && parsed.target.is_some() {
            return Err("`--phone` cannot be combined with a direct `.wasm` target".to_owned());
        }
        if parsed.open.is_some() && parsed.target.is_some() {
            return Err("`--open` cannot be combined with a direct `.wasm` target".to_owned());
        }

        let phone_container = if parsed.multi_task {
            LaunchContainer::Window
        } else {
            LaunchContainer::Tab
        };

        let mode = match (parsed.phone, parsed.target) {
            (true, _) => LaunchMode::Phone,
            (false, None) => LaunchMode::Launcher,
            (false, Some(target)) => {
                let app_id = Path::new(&target)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("guest")
                    .to_owned();
                LaunchMode::Direct { target, app_id }
            }
        };

        Ok(Self {
            mode,
            packages_dir: parsed.packages,
            open_app: parsed.open,
            phone_container,
            emulation: ViewEmulation {
                ignore_physical_input: parsed.ignore_input,
                focus_override: parsed.focus.and_then(TriState::into_override),
                in_sight_override: parsed.in_sight.and_then(TriState::into_override),
            },
        })
    }

    /// Resolves the package store directory: `--packages` override or `<state_root>/packages`.
    pub fn resolve_packages_dir(&self, state_root: &Path) -> PathBuf {
        self.packages_dir
            .clone()
            .unwrap_or_else(|| state_root.join("packages"))
    }
}

/// Resolves WaOS's persistent state directory:
/// - iOS: `<container>/Documents/WaOS` so `packages/` is visible via Files / Finder file sharing.
/// - Desktop & other targets: `~/.waos` (or `<temp>/waos` fallback).
pub fn default_state_root() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let temp = std::env::temp_dir();
    #[cfg(target_os = "ios")]
    {
        ios_state_root_from(home, temp)
    }
    #[cfg(not(target_os = "ios"))]
    {
        state_root_from(home, temp)
    }
}

pub fn state_root_from(home: Option<PathBuf>, temp_dir: PathBuf) -> PathBuf {
    home.map(|dir| dir.join(".waos"))
        .unwrap_or_else(|| temp_dir.join("waos"))
}

pub fn ios_state_root_from(home: Option<PathBuf>, temp_dir: PathBuf) -> PathBuf {
    home.map(|dir| dir.join("Documents").join("WaOS"))
        .unwrap_or_else(|| temp_dir.join("waos"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_args_launches_shell() {
        let cfg = LaunchConfig::from_args(Vec::<String>::new()).unwrap();
        assert_eq!(cfg.mode, LaunchMode::Launcher);
        assert_eq!(cfg.packages_dir, None);
        assert_eq!(cfg.emulation, ViewEmulation::default());
    }

    #[test]
    fn wasm_arg_and_packages_flag_parse_in_either_order() {
        let cfg = LaunchConfig::from_args([
            "--packages".to_owned(),
            "dist/packages".to_owned(),
            "dist/zed.wasm".to_owned(),
        ])
        .unwrap();
        assert_eq!(
            cfg.mode,
            LaunchMode::Direct {
                target: "dist/zed.wasm".to_owned(),
                app_id: "zed".to_owned(),
            }
        );
        assert_eq!(cfg.packages_dir, Some(PathBuf::from("dist/packages")));

        let cfg2 = LaunchConfig::from_args([
            "dist/zed.wasm".to_owned(),
            "--packages=/opt/waos/pkgs".to_owned(),
        ])
        .unwrap();
        assert_eq!(cfg2.packages_dir, Some(PathBuf::from("/opt/waos/pkgs")));
    }

    #[test]
    fn missing_packages_value_is_an_error() {
        assert!(LaunchConfig::from_args(["--packages".to_owned()]).is_err());
        assert!(LaunchConfig::from_args(["--packages=".to_owned()]).is_err());
    }

    #[test]
    fn phone_flag_and_subcommand_select_phone_mode() {
        let cfg = LaunchConfig::from_args(["--phone".to_owned()]).unwrap();
        assert_eq!(cfg.mode, LaunchMode::Phone);
        let cfg2 = LaunchConfig::from_args([
            "phone".to_owned(),
            "--packages".to_owned(),
            "dist/packages".to_owned(),
        ])
        .unwrap();
        assert_eq!(cfg2.mode, LaunchMode::Phone);
        assert_eq!(cfg2.packages_dir, Some(PathBuf::from("dist/packages")));
        assert!(
            LaunchConfig::from_args(["--phone".to_owned(), "dist/zed.wasm".to_owned()]).is_err()
        );
    }

    #[test]
    fn emulation_flags_parse_orthogonally() {
        let cfg = LaunchConfig::from_args([
            "--ignore-input".to_owned(),
            "--focus".to_owned(),
            "true".to_owned(),
            "--in-sight=true".to_owned(),
            "dist/zed.wasm".to_owned(),
        ])
        .unwrap();
        assert_eq!(
            cfg.emulation,
            ViewEmulation {
                ignore_physical_input: true,
                focus_override: Some(true),
                in_sight_override: Some(true),
            }
        );
    }

    #[test]
    fn state_root_and_default_packages_dir_follow_home_convention() {
        let root = state_root_from(Some(PathBuf::from("/Users/alice")), PathBuf::from("/tmp"));
        assert_eq!(root, PathBuf::from("/Users/alice/.waos"));
        let cfg = LaunchConfig::from_args(Vec::<String>::new()).unwrap();
        assert_eq!(
            cfg.resolve_packages_dir(&root),
            PathBuf::from("/Users/alice/.waos/packages")
        );
        assert_eq!(
            state_root_from(None, PathBuf::from("/tmp")),
            PathBuf::from("/tmp/waos")
        );
        assert_eq!(
            ios_state_root_from(
                Some(PathBuf::from(
                    "/var/mobile/Containers/Data/Application/UUID"
                )),
                PathBuf::from("/tmp"),
            ),
            PathBuf::from("/var/mobile/Containers/Data/Application/UUID/Documents/WaOS")
        );
        assert_eq!(
            LaunchConfig::from_mobile_args(
                [
                    "-AppleLanguages".to_owned(),
                    "(en)".to_owned(),
                    "--open".to_owned(),
                    "zed".to_owned(),
                ],
                LaunchContainer::Window,
            ),
            LaunchConfig {
                mode: LaunchMode::Phone,
                packages_dir: None,
                open_app: Some("zed".to_owned()),
                phone_container: LaunchContainer::Window,
                emulation: ViewEmulation::default(),
            }
        );
        assert_eq!(
            LaunchConfig::from_mobile_args(["--tabs".to_owned()], LaunchContainer::Window)
                .phone_container,
            LaunchContainer::Tab
        );
    }
}
