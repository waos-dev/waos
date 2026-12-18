//! Linux FreeDesktop `.desktop` launcher entry formatting, namespace sync, and Wayland
//! `XDG_ACTIVATION_TOKEN` window activation.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::os::desktop::{DESKTOP_ID_PREFIX, DesktopApp, prune_files, write_if_changed};

/// Resolves the Linux XDG applications directory (`$XDG_DATA_HOME/applications` or
/// `$HOME/.local/share/applications`).
pub fn applications_dir() -> Option<PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        })?;
    Some(data_home.join("applications"))
}

/// Synchronizes `<desktop_id>.desktop` files in `applications_dir` and validated PNG icons in
/// `icons_dir`, pruning any stale `dev.waos.app.*.desktop` or `*.png` entries.
pub fn sync_entries_in(applications_dir: &Path, icons_dir: &Path, exe: &Path, apps: &[DesktopApp]) {
    let mut wanted_desktop_files = HashSet::new();
    let mut wanted_icons = HashSet::new();

    for app in apps {
        let icon_path = write_validated_icon(icons_dir, app);
        if let Some(path) = &icon_path
            && let Some(name) = path.file_name()
        {
            wanted_icons.insert(name.to_os_string());
        }

        let file_name = format!("{}.desktop", app.desktop_id);
        let contents = format_desktop_entry(app, exe, icon_path.as_deref());
        if let Err(err) = write_if_changed(&applications_dir.join(&file_name), contents.as_bytes())
        {
            tracing::warn!(app = %app.app_id, %err, "failed to write Linux .desktop entry");
            continue;
        }
        wanted_desktop_files.insert(OsString::from(file_name));
    }

    prune_files(applications_dir, |name| {
        name.to_str()
            .is_some_and(|s| s.starts_with(DESKTOP_ID_PREFIX) && s.ends_with(".desktop"))
            && !wanted_desktop_files.contains(name)
    });
    prune_files(icons_dir, |name| {
        name.to_str()
            .is_some_and(|s| s.starts_with(DESKTOP_ID_PREFIX) && s.ends_with(".png"))
            && !wanted_icons.contains(name)
    });
}

fn write_validated_icon(icons_dir: &Path, app: &DesktopApp) -> Option<PathBuf> {
    let png = app.icon_png.as_deref()?;
    if let Err(err) = image::load_from_memory_with_format(png, image::ImageFormat::Png) {
        tracing::warn!(app = %app.app_id, %err, "ignoring invalid PNG icon");
        return None;
    }
    let path = icons_dir.join(format!("{}.png", app.desktop_id));
    match write_if_changed(&path, png) {
        Ok(()) => Some(path),
        Err(err) => {
            tracing::warn!(app = %app.app_id, %err, "failed to write Linux icon");
            None
        }
    }
}

/// Formats a FreeDesktop `.desktop` entry for `app`, applying both Exec quoting and Desktop Entry
/// general string escaping per the FreeDesktop specification.
pub fn format_desktop_entry(app: &DesktopApp, exe: &Path, icon_path: Option<&Path>) -> String {
    let name = escape_desktop_string(&app.name);
    let exec_raw = format!(
        "{} {}",
        quote_desktop_exec_arg(&exe.to_string_lossy()),
        quote_desktop_exec_arg(&format!("--open={}", app.app_id)),
    );
    let exec = escape_desktop_string(&exec_raw);
    let mut out = String::new();
    out.push_str("[Desktop Entry]\n");
    out.push_str("Type=Application\n");
    out.push_str(&format!("Name={name}\n"));
    out.push_str(&format!("Exec={exec}\n"));
    if let Some(icon) = icon_path {
        out.push_str(&format!(
            "Icon={}\n",
            escape_desktop_string(&icon.to_string_lossy())
        ));
    }
    out.push_str(&format!("StartupWMClass={}\n", app.desktop_id));
    out.push_str("StartupNotify=true\n");
    out.push_str("Terminal=false\n");
    out.push_str("Categories=Utility;\n");
    out
}

/// Escapes a Desktop Entry `string` value per the FreeDesktop specification (`\\`, `\n`, `\r`,
/// `\t`), stripping NUL bytes.
pub fn escape_desktop_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\0' => {}
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Quotes one argument for a `.desktop` `Exec=` line (before general `.desktop` string escaping).
pub fn quote_desktop_exec_arg(arg: &str) -> String {
    let escaped_percent = arg.replace('%', "%%");
    let needs_quotes = escaped_percent.is_empty()
        || escaped_percent.chars().any(|c| {
            matches!(
                c,
                ' ' | '\t'
                    | '\n'
                    | '"'
                    | '\''
                    | '\\'
                    | '>'
                    | '<'
                    | '~'
                    | '|'
                    | '&'
                    | ';'
                    | '$'
                    | '*'
                    | '?'
                    | '#'
                    | '('
                    | ')'
                    | '`'
            )
        });
    if !needs_quotes {
        return escaped_percent;
    }
    let mut out = String::with_capacity(escaped_percent.len() + 2);
    out.push('"');
    for ch in escaped_percent.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

pub(crate) fn sync_entries(icons_dir: &Path, exe: &Path, apps: &[DesktopApp]) {
    let Some(apps_dir) = applications_dir() else {
        tracing::warn!("could not resolve XDG applications directory; skipping .desktop sync");
        return;
    };
    sync_entries_in(&apps_dir, icons_dir, exe, apps);
}

pub(crate) fn configure_window(
    config: &mut waft_embedder::WindowConfig,
    desktop_id: Option<&str>,
    activation_token: Option<String>,
) {
    if desktop_id.is_some() || activation_token.is_some() {
        config.linux = waft_embedder::LinuxWindowConfig {
            app_id: desktop_id.map(str::to_owned),
            activation_token,
        };
    }
}

pub(crate) fn activate_window(
    platform: &waft_embedder::PlatformRef,
    window: &waft_embedder::WindowRef,
    activation_token: Option<&str>,
) {
    if let Some(token) = activation_token
        && let Some(winit) = platform.downcast_ref::<waft_embedder_winit::WinitPlatform>()
        && let Some(linux) = winit.linux()
    {
        linux.activate(window, token);
    }
    // `linux.activate` is a no-op on X11 and compositors without XDG activation, so always
    // perform ordinary window activation as well.
    window.activate();
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use super::*;
    use crate::os::desktop::desktop_id;

    fn sample_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(16, 16, image::Rgba([0x22, 0x88, 0xff, 0xff]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn desktop_entry_escapes_exec_backslashes_and_string_values() {
        let app = DesktopApp {
            app_id: r#"waos.app/a\b$c%d"#.to_owned(),
            desktop_id: desktop_id(r#"waos.app/a\b$c%d"#).unwrap(),
            name: "Zed\\Pro\nBeta".to_owned(),
            icon_png: None,
        };
        let content = format_desktop_entry(
            &app,
            Path::new(r#"/opt/My\Apps/waos"#),
            Some(Path::new(r#"/home/u/icons/a\b.png"#)),
        );
        assert!(content.contains("Name=Zed\\\\Pro\\nBeta\n"));
        assert!(content.contains("Icon=/home/u/icons/a\\\\b.png\n"));
        assert!(content.contains(r#"Exec="/opt/My\\\\Apps/waos" "--open=waos.app/a\\\\b\\$c%%d""#));
        assert!(content.contains("StartupNotify=true\n"));
    }

    #[test]
    fn sync_entries_creates_omits_invalid_png_and_prunes_uninstalled() {
        let tmp = tempfile::tempdir().unwrap();
        let apps_dir = tmp.path().join("applications");
        let icons_dir = tmp.path().join("icons");
        let exe = Path::new("/usr/bin/waos");

        let valid = DesktopApp {
            app_id: "waos.app/zed".to_owned(),
            desktop_id: desktop_id("waos.app/zed").unwrap(),
            name: "Zed".to_owned(),
            icon_png: Some(Arc::from(sample_png())),
        };
        let bad_icon = DesktopApp {
            app_id: "-dash-app".to_owned(),
            desktop_id: desktop_id("-dash-app").unwrap(),
            name: "Dash".to_owned(),
            icon_png: Some(Arc::from(b"not a png".as_slice())),
        };

        sync_entries_in(
            &apps_dir,
            &icons_dir,
            exe,
            &[valid.clone(), bad_icon.clone()],
        );
        assert!(
            apps_dir
                .join(format!("{}.desktop", valid.desktop_id))
                .exists()
        );
        assert!(icons_dir.join(format!("{}.png", valid.desktop_id)).exists());

        let dash_desktop =
            fs::read_to_string(apps_dir.join(format!("{}.desktop", bad_icon.desktop_id))).unwrap();
        assert!(!dash_desktop.contains("Icon="));
        assert!(dash_desktop.contains("Exec=/usr/bin/waos --open=-dash-app\n"));

        // Uninstalling removes both desktop file and icon.
        sync_entries_in(&apps_dir, &icons_dir, exe, &[]);
        assert!(
            !apps_dir
                .join(format!("{}.desktop", valid.desktop_id))
                .exists()
        );
        assert!(!icons_dir.join(format!("{}.png", valid.desktop_id)).exists());
    }
}
