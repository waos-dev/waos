//! Launch-mode classification, CLI flag parsing, and persistent state-root path rules.

use std::path::{Path, PathBuf};

use crate::logic::placement::LaunchContainer;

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

impl LaunchConfig {
    /// Default configuration on mobile hosts (iOS / Android), where OS launch arguments may
    /// include system flags (such as `-AppleLanguages`); ignores unknown flags while still
    /// honoring `--open <app_id>`, `--tabs`, and `--multi-task`.
    pub fn from_mobile_args(
        args: impl IntoIterator<Item = String>,
        default_container: LaunchContainer,
    ) -> Self {
        let mut iter = args.into_iter();
        let mut open_app = None;
        let mut phone_container = default_container;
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
            }
        }
        Self {
            mode: LaunchMode::Phone,
            packages_dir: None,
            open_app,
            phone_container,
        }
    }

    /// Parses command-line arguments (excluding argv[0]).
    ///
    /// Supports `--phone` / `phone`, `--tabs`, `--multi-task`, `--packages <dir>` /
    /// `--packages=<dir>`, `--open <app_id>` / `--open=<app_id>`, and an optional positional
    /// `<target.wasm>`.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut iter = args.into_iter();
        let mut packages_dir = None;
        let mut open_app = None;
        let mut phone = false;
        let mut phone_container = LaunchContainer::Tab;
        let mut target = None;

        while let Some(arg) = iter.next() {
            if arg == "--phone" || (arg == "phone" && target.is_none()) {
                phone = true;
            } else if arg == "--tabs" {
                phone_container = LaunchContainer::Tab;
            } else if arg == "--multi-task" {
                phone_container = LaunchContainer::Window;
            } else if arg == "--packages" {
                let dir = iter
                    .next()
                    .ok_or_else(|| "missing directory after `--packages`".to_owned())?;
                packages_dir = Some(PathBuf::from(dir));
            } else if let Some(dir) = arg.strip_prefix("--packages=") {
                if dir.is_empty() {
                    return Err("missing directory after `--packages=`".to_owned());
                }
                packages_dir = Some(PathBuf::from(dir));
            } else if arg == "--open" {
                let id = iter
                    .next()
                    .ok_or_else(|| "missing app id after `--open`".to_owned())?;
                open_app = Some(id);
            } else if let Some(id) = arg.strip_prefix("--open=") {
                if id.is_empty() {
                    return Err("missing app id after `--open=`".to_owned());
                }
                open_app = Some(id.to_owned());
            } else if arg.starts_with('-') {
                return Err(format!("unknown option `{arg}`"));
            } else if target.is_none() {
                target = Some(arg);
            } else {
                return Err(format!("unexpected argument `{arg}`"));
            }
        }

        if phone && target.is_some() {
            return Err("`--phone` cannot be combined with a direct `.wasm` target".to_owned());
        }
        if open_app.is_some() && target.is_some() {
            return Err("`--open` cannot be combined with a direct `.wasm` target".to_owned());
        }

        let mode = match (phone, target) {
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
            packages_dir,
            open_app,
            phone_container,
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
            }
        );
        assert_eq!(
            LaunchConfig::from_mobile_args(["--tabs".to_owned()], LaunchContainer::Window)
                .phone_container,
            LaunchContainer::Tab
        );
    }
}
