//! `cargo xtask built-in-apps`: the apps a WaOS build carries, each with its code compiled at
//! build time, as Android's preopt compiles its system apps into the system image.
//!
//! The list, [`LIST`], names each app by a concrete package: its id, the `.wapk`'s exact URL or
//! path, its SHA-256 and its publisher's key, as the catalog's `catalog.toml` names a publisher.
//! `add <source>` writes such an entry from a source's latest release; a build reads no source.
//!
//! The build form, `--target <triple>`, fetches each package, checks its SHA-256, its signature
//! and its publisher, and writes into `target/built-in-apps/<triple>/`:
//! - on iOS, one framework per app, `<id>.framework`, its component compiled with the engine's
//!   own settings for that target (`waos_engine::native_code_execution`), its code in
//!   `__TEXT,__waos_code`, aligned to 16 KiB, which the system maps executable and WaOS runs in
//!   place, with its package and its description (`waos::built_in_apps`) beside its binary;
//! - elsewhere, one folder per app, its package and its description: every other system compiles
//!   its built-in apps once, at first start, as any install.
//!
//! The invariant: a build does its work again only when the list, the target or the engine's
//! settings changed (`stamp`), so a build of WaOS that changed none of them costs nothing here.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use waos::built_in_apps::{CODE_END, CODE_START, DESCRIPTION, Description};
use waos_engine::{Compiler, native_code_execution};
use waos_package::{COMPONENT, Index, Package, ProgramId, PublisherKey};

/// The list of the apps WaOS carries, relative to the workspace's root.
pub const LIST: &str = "apps/waos/built-in-apps.toml";

/// The iOS version WaOS's frameworks are built for: Waft's least.
const IOS_MINIMUM_VERSION: &str = "15.0";

/// The list, as `built-in-apps.toml` holds it.
#[derive(Debug, Default, Deserialize)]
struct List {
    #[serde(default, rename = "app")]
    apps: Vec<Entry>,
}

/// One app the list names: a concrete package of it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub id: ProgramId,
    /// The `.wapk`'s exact URL, or a path relative to the workspace's root.
    pub package: String,
    /// The package file's SHA-256, 64 hex digits.
    pub sha256: String,
    /// The publisher's key, 64 hex digits, which the package must be signed with.
    pub publisher: String,
}

/// Adds the app `id`, or the one app, that the source `source` lists at its latest version to
/// the list at `root`'s [`LIST`], as a concrete entry, checked as a build checks it; signed with
/// `publisher` where given, and otherwise with the key its package is signed with, which it says
/// for the reader to compare with the publisher's own.
pub fn add(
    root: &Path,
    source: &str,
    id: Option<&ProgramId>,
    publisher: Option<&PublisherKey>,
) -> Result<Entry> {
    let client = http_client()?;
    let (index_url, package_base) = source_urls(&client, source)?;
    let index = Index::from_json(&fetch(&client, &index_url)?)
        .with_context(|| format!("reading {index_url}"))?;
    let listed = match id {
        Some(id) => (index.programs.iter())
            .find(|listed| &listed.id == id)
            .with_context(|| format!("{source} lists no {id}"))?,
        None => match index.programs.as_slice() {
            [listed] => listed,
            _ => bail!("{source} lists several apps: name one with --id"),
        },
    };
    let package = format!("{package_base}{}", listed.package);
    let bytes = fetch(&client, &package)?;
    ensure!(
        sha256(&bytes) == listed.sha256,
        "{package} is not the package {source} lists"
    );
    let downloaded = tempfile::NamedTempFile::new()?;
    fs::write(downloaded.path(), &bytes)?;
    let opened = open_package(downloaded.path(), &listed.id)?;
    let signed_with = *opened.publisher();
    if let Some(publisher) = publisher {
        ensure!(
            &signed_with == publisher,
            "{package} is signed with {}, not {}",
            signed_with.fingerprint(),
            publisher.fingerprint()
        );
    }
    let entry = Entry {
        id: listed.id.clone(),
        package,
        sha256: hex::encode(listed.sha256),
        publisher: signed_with.to_hex(),
    };
    write_entry(&root.join(LIST), &entry)?;
    Ok(entry)
}

/// The URL of `source`'s index, and the base its packages' URLs are relative to, concrete: a
/// GitHub repository's latest release by its tag, a website's `.well-known/waos/` folder.
fn source_urls(client: &reqwest::blocking::Client, source: &str) -> Result<(String, String)> {
    if let Some(repository) = source.strip_prefix("github.com/") {
        let latest = format!("https://github.com/{repository}/releases/latest");
        let response = client.get(&latest).send()?;
        let tag = (response.headers().get(reqwest::header::LOCATION))
            .and_then(|location| location.to_str().ok())
            .and_then(|location| location.rsplit_once("/tag/"))
            .map(|(_, tag)| tag.to_owned())
            .with_context(|| format!("{repository} has no latest release"))?;
        let base = format!("https://github.com/{repository}/releases/download/{tag}/");
        return Ok((format!("{base}index.json"), base));
    }
    let base = format!("https://{source}/.well-known/waos/");
    Ok((format!("{base}index.json"), base))
}

/// Appends `entry` to the list at `list`, made where there is none, keeping what it says.
fn write_entry(list: &Path, entry: &Entry) -> Result<()> {
    let text = fs::read_to_string(list).unwrap_or_default();
    let mut document: toml_edit::DocumentMut = text.parse()?;
    let apps = document
        .entry("app")
        .or_insert(toml_edit::Item::ArrayOfTables(Default::default()))
        .as_array_of_tables_mut()
        .context("`app` in the list is an array of tables")?;
    apps.retain(|app| app.get("id").and_then(|id| id.as_str()) != Some(entry.id.as_str()));
    let mut table = toml_edit::Table::new();
    table["id"] = toml_edit::value(entry.id.as_str());
    table["package"] = toml_edit::value(&entry.package);
    table["sha256"] = toml_edit::value(&entry.sha256);
    table["publisher"] = toml_edit::value(&entry.publisher);
    apps.push(table);
    fs::write(list, document.to_string()).with_context(|| format!("writing {}", list.display()))
}

/// Builds the apps the list at `root` names for `target` into `target/built-in-apps/<target>/`,
/// unless the stamp there says they are built already; answers the folder.
pub fn build(root: &Path, target: &str) -> Result<PathBuf> {
    let list_path = root.join(LIST);
    let list_text = fs::read_to_string(&list_path).unwrap_or_default();
    let list: List =
        toml::from_str(&list_text).with_context(|| format!("reading {}", list_path.display()))?;
    // Only iOS, which makes no code executable itself, runs prebuilt code; every other system
    // compiles its built-in apps once, at first start, as any install.
    let compiler = (prebuilds_code(target))
        .then(|| Compiler::for_target(target, native_code_execution(target)?))
        .transpose()?;
    let out = root.join("target/built-in-apps").join(target);
    let stamp = stamp(&list_text, target, compiler.as_ref())?;
    let stamp_path = out.join("stamp");
    if fs::read_to_string(&stamp_path).is_ok_and(|kept| kept == stamp) {
        println!("built-in apps for {target}: up to date");
        return Ok(out);
    }
    if out.exists() {
        fs::remove_dir_all(&out).with_context(|| format!("clearing {}", out.display()))?;
    }
    fs::create_dir_all(&out)?;
    let client = http_client()?;
    for entry in &list.apps {
        build_app(root, &client, compiler.as_ref(), target, entry, &out)
            .with_context(|| format!("building the built-in app {}", entry.id))?;
    }
    fs::write(&stamp_path, stamp)?;
    Ok(out)
}

/// What the build's output was made from: the list, the target and, where it prebuilds code, the
/// engine's settings, which the code a compiler writes for the smallest component carries in its
/// header.
fn stamp(list: &str, target: &str, compiler: Option<&Compiler>) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(list.as_bytes());
    hasher.update(target.as_bytes());
    if let Some(compiler) = compiler {
        hasher.update(compiler.compile_bytes(b"(component)")?);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Fetches, checks, compiles and places `entry`'s app in `out`.
fn build_app(
    root: &Path,
    client: &reqwest::blocking::Client,
    compiler: Option<&Compiler>,
    target: &str,
    entry: &Entry,
    out: &Path,
) -> Result<()> {
    let file = package_file(root, client, entry)?;
    let bytes = fs::read(&file)?;
    let expected: [u8; 32] = hex::decode(&entry.sha256)?
        .try_into()
        .ok()
        .context("sha256 is 64 hex digits")?;
    ensure!(
        sha256(&bytes) == expected,
        "{} is not the package listed",
        entry.package
    );
    let publisher: PublisherKey = entry.publisher.parse()?;
    let mut package = open_package(&file, &entry.id)?;
    ensure!(
        package.publisher() == &publisher,
        "{} is signed with {}, not the listed {}",
        entry.package,
        package.publisher().fingerprint(),
        publisher.fingerprint()
    );
    let unpacked = tempfile::tempdir()?;
    package.unpack(unpacked.path())?;
    let component_path = unpacked.path().join(COMPONENT);
    let component = fs::read(&component_path)?;
    let package_name = format!("{}.wapk", entry.id);
    let description = Description {
        id: entry.id.to_string(),
        version: package.manifest().version().to_string(),
        package: package_name.clone(),
        component_sha256: sha256(&component),
        component_len: component.len() as u64,
    };
    let folder = match compiler {
        Some(compiler) => {
            let framework = out.join(format!("{}.framework", entry.id));
            fs::create_dir_all(&framework)?;
            let code = compiler.compile_bytes(&component)?;
            link_framework(&framework, &entry.id, &code, &description.version, target)?;
            framework
        }
        None => {
            let folder = out.join(entry.id.as_str());
            fs::create_dir_all(&folder)?;
            folder
        }
    };
    fs::write(folder.join(&package_name), &bytes)?;
    fs::write(
        folder.join(DESCRIPTION),
        serde_json::to_vec_pretty(&description)?,
    )?;
    println!(
        "built-in app {} {}: {}",
        entry.id,
        description.version,
        folder.display()
    );
    Ok(())
}

/// Links `code` into `framework`'s binary, in `__TEXT,__waos_code` aligned to 16 KiB between
/// [`CODE_START`] and [`CODE_END`], with the framework's `Info.plist`.
fn link_framework(
    framework: &Path,
    id: &ProgramId,
    code: &[u8],
    version: &str,
    target: &str,
) -> Result<()> {
    let build = tempfile::tempdir()?;
    let code_file = build.path().join("code.cwasm");
    fs::write(&code_file, code)?;
    let assembly = build.path().join("code.s");
    fs::write(
        &assembly,
        format!(
            ".section __TEXT,__waos_code\n.p2align 14\n.globl _{CODE_START}\n_{CODE_START}:\n\
             .incbin \"{}\"\n.globl _{CODE_END}\n_{CODE_END}:\n.p2align 14\n",
            code_file.display()
        ),
    )?;
    let executable = id.as_str();
    let sdk = if target.ends_with("-sim") {
        "iphonesimulator"
    } else {
        "iphoneos"
    };
    let status = Command::new("xcrun")
        .args(["--sdk", sdk, "clang", "-target"])
        .arg(clang_target(target))
        .args(["-dynamiclib", "-o"])
        .arg(framework.join(executable))
        .arg(format!(
            "-Wl,-install_name,@rpath/{executable}.framework/{executable}"
        ))
        .arg(&assembly)
        .status()
        .context("running clang")?;
    ensure!(status.success(), "clang failed to link {executable}");
    fs::write(
        framework.join("Info.plist"),
        framework_info_plist(id, version, sdk),
    )?;
    Ok(())
}

/// clang's target for a Rust iOS target triple.
fn clang_target(target: &str) -> String {
    let simulator = if target.ends_with("-sim") {
        "-simulator"
    } else {
        ""
    };
    format!("arm64-apple-ios{IOS_MINIMUM_VERSION}{simulator}")
}

fn framework_info_plist(id: &ProgramId, version: &str, sdk: &str) -> String {
    let platform = if sdk == "iphoneos" {
        "iPhoneOS"
    } else {
        "iPhoneSimulator"
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>{id}</string>
	<key>CFBundleIdentifier</key>
	<string>dev.waos.app.built-in.{id}</string>
	<key>CFBundleName</key>
	<string>{id}</string>
	<key>CFBundlePackageType</key>
	<string>FMWK</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>CFBundleSupportedPlatforms</key>
	<array>
		<string>{platform}</string>
	</array>
	<key>MinimumOSVersion</key>
	<string>{IOS_MINIMUM_VERSION}</string>
</dict>
</plist>
"#
    )
}

/// Whether apps' code is prebuilt for `target`: iOS's, which makes no code executable itself
/// without a debugger, so its built-in apps' code comes in their frameworks.
fn prebuilds_code(target: &str) -> bool {
    target.contains("-apple-ios")
}

/// The file of the package `entry` names: its path, or the copy fetched once into the folder of
/// packages fetched, named by its digest.
fn package_file(root: &Path, client: &reqwest::blocking::Client, entry: &Entry) -> Result<PathBuf> {
    if !entry.package.starts_with("https://") {
        return Ok(root.join(&entry.package));
    }
    let fetched = root
        .join("target/built-in-apps/packages")
        .join(format!("{}.wapk", entry.sha256));
    if !fetched.is_file() {
        let bytes = fetch(client, &entry.package)?;
        fs::create_dir_all(fetched.parent().expect("a folder"))?;
        fs::write(&fetched, &bytes)?;
    }
    Ok(fetched)
}

/// The package at `file`, opened as WaOS opens one, which checks its signature, and of `id`.
fn open_package(file: &Path, id: &ProgramId) -> Result<Package> {
    let package = Package::open(file)?;
    ensure!(
        package.manifest().id() == id,
        "the package is of {}, not {id}",
        package.manifest().id()
    );
    Ok(package)
}

fn http_client() -> Result<reqwest::blocking::Client> {
    // A package is tens of megabytes, which take as long as they take: only connecting is timed.
    Ok(reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(None)
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()?)
}

/// The bytes at `url`, following its redirects, as a download from GitHub's releases takes.
fn fetch(client: &reqwest::blocking::Client, url: &str) -> Result<Vec<u8>> {
    let mut url = url.to_owned();
    for _ in 0..10 {
        let response = client.get(&url).send()?;
        if response.status().is_redirection() {
            url = (response.headers().get(reqwest::header::LOCATION))
                .and_then(|location| location.to_str().ok())
                .context("a redirect names where")?
                .to_owned();
            continue;
        }
        let mut response = response.error_for_status()?;
        let mut bytes = Vec::new();
        response.read_to_end(&mut bytes)?;
        return Ok(bytes);
    }
    bail!("too many redirects fetching {url}")
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
