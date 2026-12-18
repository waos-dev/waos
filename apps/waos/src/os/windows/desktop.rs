//! Windows Start menu `.lnk` planning, multi-size `.ico` encoding, taskbar relaunch command
//! quoting, `Start Menu\Programs\WaOS\` namespace sync, and COM `IShellLinkW` shortcut writing.

#![allow(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::FilterType;

use crate::os::desktop::{DESKTOP_ID_PREFIX, DesktopApp, prune_files, write_if_changed};

/// Standard Windows `.ico` sizes (PNG-encoded frames supported since Windows Vista).
const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// Parameters passed to the Windows COM shortcut writer (`os::write_windows_shortcut`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsShortcut {
    pub path: PathBuf,
    pub target: PathBuf,
    pub arguments: String,
    pub app_user_model_id: String,
    pub icon: Option<PathBuf>,
    pub description: String,
}

/// Plans all Windows Start menu shortcuts for `apps` inside `folder`.
///
/// Duplicate display names (matched case-insensitively) are disambiguated with `(<app_id>)` from
/// the wanted list alone, without probing disk state.
pub fn plan_shortcuts(
    folder: &Path,
    apps: &[DesktopApp],
    exe: &Path,
    icons: &HashMap<String, PathBuf>,
) -> Vec<WindowsShortcut> {
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for app in apps {
        let stem = sanitize_filename(&app.name, &app.desktop_id).to_lowercase();
        *name_counts.entry(stem).or_default() += 1;
    }

    apps.iter()
        .map(|app| {
            let base = sanitize_filename(&app.name, &app.desktop_id);
            let stem = if name_counts[&base.to_lowercase()] > 1 {
                sanitize_filename(&format!("{} ({})", app.name, app.app_id), &app.desktop_id)
            } else {
                base
            };
            WindowsShortcut {
                path: folder.join(format!("{stem}.lnk")),
                target: exe.to_path_buf(),
                arguments: relaunch_arguments(&app.app_id),
                app_user_model_id: app.desktop_id.clone(),
                icon: icons.get(&app.app_id).cloned(),
                description: app.name.clone(),
            }
        })
        .collect()
}

/// Command line written to `System.AppUserModel.RelaunchCommand` on Windows.
pub fn relaunch_command(exe: &Path, app_id: &str) -> String {
    format!(
        "{} {}",
        quote_windows_arg(&exe.to_string_lossy()),
        relaunch_arguments(app_id)
    )
}

/// Argument string written to a Windows Start menu `.lnk` shortcut (`IShellLinkW::SetArguments`).
pub fn relaunch_arguments(app_id: &str) -> String {
    quote_windows_arg(&format!("--open={app_id}"))
}

/// Quotes one Windows command-line argument using standard `CommandLineToArgvW` rules.
pub fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                out.push('\\');
            }
            '"' => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push('\\');
                out.push('"');
            }
            _ => {
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Sanitizes an app display name into a valid Windows filename stem, avoiding reserved characters
/// and DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM0`..`COM9`, `LPT0`..`LPT9`).
pub fn sanitize_filename(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    let stem = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let is_reserved_device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|last: char| last.is_ascii_digit()));
    if trimmed.is_empty() || is_reserved_device {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Encodes a PNG image into a multi-size Windows `.ico`.
pub fn encode_ico(png: &[u8]) -> Result<Vec<u8>, image::ImageError> {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.to_rgba8();
    let frames: Vec<IcoFrame<'_>> = ICO_SIZES
        .iter()
        .map(|&size| {
            let scaled = image::imageops::resize(&picture, size, size, FilterType::Lanczos3);
            IcoFrame::as_png(scaled.as_raw(), size, size, image::ExtendedColorType::Rgba8)
        })
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    IcoEncoder::new(&mut out).encode_images(&frames)?;
    Ok(out)
}

pub(crate) fn sync_entries(icons_dir: &Path, exe: &Path, apps: &[DesktopApp]) {
    let Some(programs_dir) = com::start_menu_programs_dir() else {
        tracing::warn!("could not resolve Windows Start menu Programs folder; skipping .lnk sync");
        return;
    };
    let folder = programs_dir.join("WaOS");
    let mut icons = HashMap::new();
    let mut wanted_icons = HashSet::new();

    for app in apps {
        if let Some(png) = app.icon_png.as_deref() {
            let file_name = format!("{}.ico", app.desktop_id);
            let ico_path = icons_dir.join(&file_name);
            match encode_ico(png)
                .map_err(std::io::Error::other)
                .and_then(|bytes| write_if_changed(&ico_path, &bytes))
            {
                Ok(()) => {
                    wanted_icons.insert(file_name.to_lowercase());
                    icons.insert(app.app_id.clone(), ico_path);
                }
                Err(err) => {
                    tracing::warn!(app = %app.app_id, %err, "failed to write Windows .ico; using iconless shortcut");
                }
            }
        }
    }

    let mut wanted_links = HashSet::new();
    let shortcuts = plan_shortcuts(&folder, apps, exe, &icons);
    if !shortcuts.is_empty()
        && let Err(err) = std::fs::create_dir_all(&folder)
    {
        tracing::warn!(path = %folder.display(), %err, "failed to create WaOS Start menu folder");
        return;
    }
    for shortcut in &shortcuts {
        if let Err(err) = com::write_shortcut(shortcut) {
            tracing::warn!(path = %shortcut.path.display(), %err, "failed to write Start menu shortcut");
            continue;
        }
        if let Some(name) = shortcut.path.file_name() {
            wanted_links.insert(name.to_string_lossy().to_lowercase());
        }
    }

    prune_files(&folder, |name| {
        let lower = name.to_string_lossy().to_lowercase();
        lower.ends_with(".lnk") && !wanted_links.contains(&lower)
    });
    prune_files(icons_dir, |name| {
        let lower = name.to_string_lossy().to_lowercase();
        lower.starts_with(DESKTOP_ID_PREFIX)
            && lower.ends_with(".ico")
            && !wanted_icons.contains(&lower)
    });
}

pub(crate) fn configure_window(
    config: &mut waft_embedder::WindowConfig,
    app_id: &str,
    desktop_id: Option<&str>,
    display_name: &str,
    icons_dir: &Path,
    exe: &Path,
) {
    let Some(desktop_id) = desktop_id else {
        return;
    };
    let ico = icons_dir.join(format!("{desktop_id}.ico"));
    // Windows silently drops the entire relaunch (command + name) if the icon path cannot be
    // loaded, so only pass it when the generated `.ico` exists on disk.
    let icon = ico.exists().then_some(waft_embedder::WindowsIconResource {
        path: ico,
        index: 0,
    });
    config.windows = waft_embedder::WindowsWindowConfig {
        app_user_model_id: Some(desktop_id.to_owned()),
        relaunch: Some(waft_embedder::WindowsRelaunch {
            command: relaunch_command(exe, app_id),
            display_name: display_name.to_owned(),
            icon,
        }),
    };
}

mod com {
    use std::ffi::OsString;
    use std::io;
    use std::mem::ManuallyDrop;
    use std::os::windows::ffi::OsStringExt as _;
    use std::path::PathBuf;

    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize, IPersistFile,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SHStrDupW, ShellLink,
    };
    use windows::core::{HSTRING, Interface as _};

    use super::WindowsShortcut;

    pub(super) fn start_menu_programs_dir() -> Option<PathBuf> {
        // SAFETY: `FOLDERID_Programs` is a static GUID; the returned `PWSTR` is allocated by COM
        // and freed once below via `CoTaskMemFree`.
        let raw =
            unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None) }.ok()?;
        let path = (!raw.is_null()).then(|| {
            let wide = unsafe { raw.as_wide() };
            PathBuf::from(OsString::from_wide(wide))
        });
        unsafe { CoTaskMemFree(Some(raw.0.cast())) };
        path
    }

    pub(super) fn write_shortcut(shortcut: &WindowsShortcut) -> io::Result<()> {
        let _apartment = ComApartment::enter()?;
        save_shortcut(shortcut).map_err(io::Error::from)
    }

    fn save_shortcut(shortcut: &WindowsShortcut) -> windows::core::Result<()> {
        // SAFETY: COM STA is initialized on this thread for the duration of the call, and every
        // `HSTRING` outlives the COM method that copies it.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(shortcut.target.as_os_str()))?;
            link.SetArguments(&HSTRING::from(shortcut.arguments.as_str()))?;
            link.SetDescription(&HSTRING::from(shortcut.description.as_str()))?;
            if let Some(icon) = &shortcut.icon {
                link.SetIconLocation(&HSTRING::from(icon.as_os_str()), 0)?;
            }
            let properties: IPropertyStore = link.cast()?;
            let id = string_property(&shortcut.app_user_model_id)?;
            properties.SetValue(&PKEY_AppUserModel_ID, &id)?;
            properties.Commit()?;
            let file: IPersistFile = link.cast()?;
            file.Save(&HSTRING::from(shortcut.path.as_os_str()), true)
        }
    }

    fn string_property(text: &str) -> windows::core::Result<PROPVARIANT> {
        // SAFETY: `SHStrDupW` allocates a COM-owned wide string freed by `PROPVARIANT`'s Drop.
        let copy = unsafe { SHStrDupW(&HSTRING::from(text)) }?;
        Ok(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_LPWSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 { pwszVal: copy },
                }),
            },
        })
    }

    struct ComApartment;

    impl ComApartment {
        fn enter() -> io::Result<Self> {
            // SAFETY: paired with `CoUninitialize` in `Drop` on the same thread.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .map_err(io::Error::from)?;
            Ok(Self)
        }
    }

    impl Drop for ComApartment {
        fn drop(&mut self) {
            // SAFETY: `ComApartment::enter` succeeded on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::desktop::desktop_id;

    fn sample_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(32, 32, image::Rgba([0x22, 0x88, 0xff, 0xff]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn relaunch_command_quotes_spaces_and_leading_dashes() {
        assert_eq!(
            relaunch_command(Path::new(r"C:\Program Files\WaOS\waos.exe"), "waos.app/zed"),
            r#""C:\Program Files\WaOS\waos.exe" --open=waos.app/zed"#
        );
        assert_eq!(relaunch_arguments("-dash-app"), "--open=-dash-app");
        assert_eq!(quote_windows_arg(r#"my "app"\"#), r#""my \"app\"\\""#);
    }

    #[test]
    fn sanitize_filename_handles_invalid_chars_and_reserved_devices() {
        let fallback = "dev.waos.app.h0";
        assert_eq!(sanitize_filename("A/B: C?", fallback), "A_B_ C_");
        assert_eq!(sanitize_filename("Notes. ", fallback), "Notes");
        assert_eq!(sanitize_filename("...", fallback), fallback);
        assert_eq!(sanitize_filename("CON", fallback), fallback);
        assert_eq!(sanitize_filename("com1.txt", fallback), fallback);
        assert_eq!(sanitize_filename("Comet", fallback), "Comet");
    }

    #[test]
    fn plan_shortcuts_disambiguates_duplicate_names_case_insensitively() {
        let folder = Path::new(r"C:\Start\WaOS");
        let exe = Path::new(r"C:\Program Files\WaOS\waos.exe");
        let apps = vec![
            DesktopApp {
                app_id: "a.dev/notes".to_owned(),
                desktop_id: desktop_id("a.dev/notes").unwrap(),
                name: "Notes".to_owned(),
                icon_png: None,
            },
            DesktopApp {
                app_id: "b.dev/notes".to_owned(),
                desktop_id: desktop_id("b.dev/notes").unwrap(),
                name: "notes".to_owned(),
                icon_png: None,
            },
            DesktopApp {
                app_id: "waos.app/zed".to_owned(),
                desktop_id: desktop_id("waos.app/zed").unwrap(),
                name: "Zed".to_owned(),
                icon_png: None,
            },
        ];

        let planned = plan_shortcuts(folder, &apps, exe, &HashMap::new());
        assert_eq!(planned[0].path, folder.join("Notes (a.dev_notes).lnk"));
        assert_eq!(planned[1].path, folder.join("notes (b.dev_notes).lnk"));
        assert_eq!(planned[2].path, folder.join("Zed.lnk"));
    }

    #[test]
    fn encode_ico_builds_valid_multi_size_directory() {
        let ico = encode_ico(&sample_png()).unwrap();
        assert_eq!(u16::from_le_bytes([ico[0], ico[1]]), 0);
        assert_eq!(u16::from_le_bytes([ico[2], ico[3]]), 1);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), ICO_SIZES.len() as u16);
    }
}
