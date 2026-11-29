//! Packages a test writes as a publisher does: signed `.wapk`s with a small icon, which a test
//! installs, opens with WaOS or serves from a source.

use std::fs;
use std::path::{Path, PathBuf};

use waos_package::{Manifest, SigningKey};

/// The side of a test package's icon, the least a package's icon check takes.
pub const ICON_SIDE: u32 = 256;

/// The colour of every pixel of a test package's icon.
pub const ICON_PIXEL: [u8; 4] = [0x3b, 0x82, 0xf6, 0xff];

/// A PNG of [`ICON_SIDE`] by [`ICON_SIDE`] of [`ICON_PIXEL`], as a package's icon is.
pub fn icon() -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, ICON_SIDE, ICON_SIDE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels = ICON_PIXEL.repeat((ICON_SIDE * ICON_SIDE) as usize);
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    png
}

/// A package of `id` at `version`, named `name`, made of `component`, signed with `key` and
/// written in `folder` as `<id>-<version>.wapk`.
pub fn write_package(
    folder: &Path,
    id: &str,
    name: &str,
    version: &str,
    component: &[u8],
    key: &SigningKey,
) -> PathBuf {
    let manifest = Manifest::new(id.parse().unwrap(), name, version.parse().unwrap()).unwrap();
    write_package_of(folder, &manifest, component, key)
}

/// `component` packaged under `manifest`, signed with `key`, in `folder`.
pub fn write_package_of(
    folder: &Path,
    manifest: &Manifest,
    component: &[u8],
    key: &SigningKey,
) -> PathBuf {
    write_package_showing(folder, manifest, component, &icon(), key)
}

/// `component` packaged under `manifest` with the PNG `icon`, signed with `key`, in `folder`.
pub fn write_package_showing(
    folder: &Path,
    manifest: &Manifest,
    component: &[u8],
    icon: &[u8],
    key: &SigningKey,
) -> PathBuf {
    let (id, version) = (manifest.id(), manifest.version());
    let component_file = folder.join(format!("{id}-{version}.wasm"));
    fs::write(&component_file, component).unwrap();
    let icon_file = folder.join("icon.png");
    fs::write(&icon_file, icon).unwrap();
    let path = folder.join(format!("{id}-{version}.wapk"));
    waos_package::write(&path, manifest, &component_file, &icon_file, key).unwrap();
    path
}
