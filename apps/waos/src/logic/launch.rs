//! Launch-mode classification and persistent state-root path rules.

use std::path::{Path, PathBuf};

/// What a desktop invocation of `waos-app` runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchMode {
    /// Open the multi-app Launcher shell (no target argument).
    Launcher,
    /// Run a single `.wasm` component directly and quit when it exits.
    Direct { target: String, app_id: String },
}

impl LaunchMode {
    /// Classifies command-line arguments (excluding argv[0]).
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Self {
        let Some(target) = args.into_iter().next() else {
            return Self::Launcher;
        };
        let app_id = Path::new(&target)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("guest")
            .to_owned();
        Self::Direct { target, app_id }
    }
}

/// Resolves WaOS's persistent desktop state directory (`~/.waos-desktop` or temp fallback).
pub fn default_state_root() -> PathBuf {
    state_root_from(
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::temp_dir(),
    )
}

pub fn state_root_from(home: Option<PathBuf>, temp_dir: PathBuf) -> PathBuf {
    home.map(|dir| dir.join(".waos-desktop"))
        .unwrap_or_else(|| temp_dir.join("waos-desktop"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_args_launches_shell() {
        assert_eq!(
            LaunchMode::from_args(Vec::<String>::new()),
            LaunchMode::Launcher
        );
    }

    #[test]
    fn wasm_arg_derives_direct_mode_and_app_id() {
        assert_eq!(
            LaunchMode::from_args(["dist/hummingbird.wasm".to_owned()]),
            LaunchMode::Direct {
                target: "dist/hummingbird.wasm".to_owned(),
                app_id: "hummingbird".to_owned(),
            }
        );
    }

    #[test]
    fn state_root_prefers_home_then_falls_back_to_temp() {
        assert_eq!(
            state_root_from(Some(PathBuf::from("/Users/alice")), PathBuf::from("/tmp")),
            PathBuf::from("/Users/alice/.waos-desktop")
        );
        assert_eq!(
            state_root_from(None, PathBuf::from("/tmp")),
            PathBuf::from("/tmp/waos-desktop")
        );
    }
}
