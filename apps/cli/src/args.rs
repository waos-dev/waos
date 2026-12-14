//! Declarative `clap`-based command-line argument parser for `waos` and `waos-headless`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{ArgGroup, Args, CommandFactory, Parser, Subcommand, ValueEnum};
use waos_cap_files::DirRights;

/// Returns `true` when `arg` is a headless CLI subcommand (or help flag) that `waos` should
/// dispatch directly without booting the GUI shell.
pub fn is_cli_subcommand(arg: &str) -> bool {
    matches!(
        arg,
        "run"
            | "pack"
            | "install"
            | "uninstall"
            | "list"
            | "source"
            | "repo"
            | "ext"
            | "help"
            | "-h"
            | "--help"
    )
}

/// Result of parsing CLI arguments.
#[derive(Debug, PartialEq)]
pub enum ParseOutcome {
    Command(Command),
    /// Help or version text was formatted by `clap`; print to stdout and exit 0.
    Help(String),
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Run(RunConfig),
    Pack(PackConfig),
    Install(InstallConfig),
    Uninstall(UninstallConfig),
    List(ListConfig),
    Source(SourceCommand),
    Repo(RepoCommand),
    Ext(ExtCommand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum TriState {
    True,
    False,
    Auto,
}

impl TriState {
    pub fn as_param(self) -> &'static str {
        match self {
            Self::True => "true",
            Self::False => "false",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum ExtCommand {
    List {
        json: bool,
    },
    Call {
        pid: Option<u32>,
        method: String,
        params: BTreeMap<String, String>,
    },
    Ps {
        pid: Option<u32>,
        app: Option<String>,
        json: bool,
    },
    Logs {
        pid: Option<u32>,
        app: String,
        tail: Option<usize>,
        json: bool,
    },
    Screenshot {
        pid: Option<u32>,
        app: Option<String>,
        view_id: Option<u64>,
        out: PathBuf,
    },
    Input {
        pid: Option<u32>,
        app: Option<String>,
        view_id: Option<u64>,
        action: ExtInputAction,
    },
    Emulate {
        pid: Option<u32>,
        app: Option<String>,
        view_id: Option<u64>,
        ignore_input: Option<bool>,
        focus: Option<TriState>,
        in_sight: Option<TriState>,
    },
}

#[derive(Debug, PartialEq, Subcommand)]
pub enum ExtInputAction {
    /// Focus the view and bring its host window forward.
    Focus,
    /// Request a graceful close of the view.
    Close,
    /// Move the synthetic pointer to `(x, y)` in logical points.
    Move {
        #[arg(allow_hyphen_values = true)]
        x: f64,
        #[arg(allow_hyphen_values = true)]
        y: f64,
    },
    /// Click the primary button at `(x, y)` in logical points.
    Click {
        #[arg(allow_hyphen_values = true)]
        x: f64,
        #[arg(allow_hyphen_values = true)]
        y: f64,
    },
    /// Scroll at `(x, y)` by `(dx, dy)` logical pixels (`+dy` scrolls down).
    Scroll {
        #[arg(allow_hyphen_values = true)]
        x: f64,
        #[arg(allow_hyphen_values = true)]
        y: f64,
        #[arg(allow_hyphen_values = true)]
        dx: f64,
        #[arg(allow_hyphen_values = true)]
        dy: f64,
    },
    /// Tap a key by Flutter/Unicode logical key code (decimal or `0x` hex).
    Key {
        logical: String,
        #[arg(long)]
        text: Option<String>,
    },
    /// Type a UTF-8 string as keystrokes.
    Type { text: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct PackConfig {
    pub src_dir: PathBuf,
    pub output: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InstallConfig {
    pub target: String,
    pub source: Option<String>,
    pub packages_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UninstallConfig {
    pub id: String,
    pub packages_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ListConfig {
    pub packages_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SourceCommand {
    List,
    Add(String),
    Remove(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum RepoCommand {
    Index {
        dir: PathBuf,
    },
    Serve {
        dir: PathBuf,
        bind: String,
        port: u16,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountArg {
    pub guest_path: String,
    pub host_path: PathBuf,
    pub rights: DirRights,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RunConfig {
    pub target: String,
    pub packages_dir: Option<PathBuf>,
    pub allow: Vec<String>,
    pub mounts: Vec<MountArg>,
    pub env_vars: Vec<(String, String)>,
    pub guest_args: Vec<String>,
    pub revoke_after_ms: Option<u64>,
    pub verbose: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "waos",
    about = "WaOS desktop shell, headless WASI 0.3 runner, packager, and live ext inspector",
    after_help = "GUI Shell:\n  waos [--phone] [--tabs|--multi-task] [--ignore-input] [--focus true|false|auto]\n       [--in-sight true|false|auto] [--packages <dir>] [--open <app>] [<app.wasm>]",
    no_binary_name = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<CliSubcommand>,
}

#[derive(Debug, Subcommand)]
enum CliSubcommand {
    /// Run a WASI 0.3 component or installed package headlessly.
    Run(RunArgs),
    /// Pack a package directory containing `manifest.toml` into a `.wapk` archive.
    Pack(PackArgs),
    /// Install a package from a `.wapk`, directory, URL, source, or publisher ID.
    Install(InstallArgs),
    /// Uninstall an installed package by ID, slug, or command.
    Uninstall(UninstallArgs),
    /// List installed packages.
    List(ListArgs),
    /// Manage configured package sources.
    Source(SourceArgs),
    /// Index or serve a static WaOS package repository over HTTP.
    Repo(RepoArgs),
    /// Inspect and drive a running WaOS GUI host over its local service extension bus.
    Ext(ExtArgs),
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Component `.wasm` file or `pkg://<id>[#<component>]`.
    #[arg(value_name = "TARGET")]
    target: String,

    /// Override installed packages directory (default: ~/.waos/packages).
    #[arg(long, value_name = "DIR")]
    packages: Option<PathBuf>,

    /// Pre-approve capabilities without prompting (comma-separated, repeatable).
    #[arg(long, value_name = "CAP", value_delimiter = ',')]
    allow: Vec<String>,

    /// Mount a host directory read-only as `GUEST=HOST` (repeatable).
    #[arg(long, value_name = "GUEST=HOST", value_parser = parse_ro_mount)]
    ro: Vec<MountArg>,

    /// Mount a host directory read-write as `GUEST=HOST` (repeatable).
    #[arg(long, value_name = "GUEST=HOST", value_parser = parse_rw_mount)]
    rw: Vec<MountArg>,

    /// Set a guest environment variable as `KEY=VALUE` (repeatable).
    #[arg(long, value_name = "KEY=VALUE", value_parser = parse_env_pair)]
    env: Vec<(String, String)>,

    /// Revoke all mounted capabilities after N milliseconds.
    #[arg(long, value_name = "MS")]
    revoke_after: Option<u64>,

    /// Print the assembled namespace and capability spec before running.
    #[arg(short, long)]
    verbose: bool,

    /// Arguments forwarded to the guest component (use `--` to pass guest flags).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    guest_args: Vec<String>,
}

#[derive(Debug, Args)]
struct PackArgs {
    #[arg(value_name = "PACKAGE_DIR")]
    src_dir: PathBuf,
    #[arg(short = 'o', long = "output", value_name = "OUT.WAPK")]
    output: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct InstallArgs {
    #[arg(value_name = "TARGET")]
    target: String,
    #[arg(long, value_name = "URL|DIR")]
    source: Option<String>,
    #[arg(long, value_name = "DIR")]
    packages: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct UninstallArgs {
    #[arg(value_name = "PKG_ID")]
    id: String,
    #[arg(long, value_name = "DIR")]
    packages: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct ListArgs {
    #[arg(long, value_name = "DIR")]
    packages: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct SourceArgs {
    #[command(subcommand)]
    action: Option<SourceSubcommand>,
}

#[derive(Debug, Subcommand)]
enum SourceSubcommand {
    /// List configured package sources.
    List,
    /// Add a package source URL, domain, GitHub repo, or local directory.
    Add { url: String },
    /// Remove a configured package source.
    #[command(alias = "rm")]
    Remove { url: String },
}

#[derive(Debug, Args)]
struct RepoArgs {
    #[command(subcommand)]
    action: RepoSubcommand,
}

#[derive(Debug, Subcommand)]
enum RepoSubcommand {
    /// Generate `index.json` and extracted icons for a folder of `.wapk` archives.
    Index { dir: PathBuf },
    /// Serve a package repository directory over HTTP.
    Serve {
        dir: PathBuf,
        #[arg(long, default_value = "0.0.0.0")]
        bind: String,
        #[arg(short = 'p', long, default_value_t = 8080)]
        port: u16,
    },
}

#[derive(Debug, Args)]
struct ExtArgs {
    #[command(subcommand)]
    action: Option<ExtSubcommand>,
}

#[derive(Debug, Subcommand)]
enum ExtSubcommand {
    /// Discover running WaOS GUI hosts and their registered extensions.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Inspect running guest apps, lifecycles, view geometry, overrides, and queue depth.
    Ps {
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long = "app", conflicts_with = "app_pos")]
        app_flag: Option<String>,
        #[arg(value_name = "APP")]
        app_pos: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Read a guest app's captured stdout/stderr ring buffer (read-only).
    Logs {
        #[arg(long)]
        pid: Option<u32>,
        app: String,
        #[arg(long, value_name = "BYTES")]
        tail: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Capture a guest view's currently presented WebGPU frame as a PNG (read-only).
    Screenshot {
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long = "view", value_name = "ID")]
        view_id: Option<u64>,
        #[arg(value_name = "APP", required_unless_present = "view_id")]
        app: Option<String>,
        #[arg(short = 'o', long = "out", value_name = "FILE.PNG")]
        out: PathBuf,
    },
    /// Inject synthetic pointer, scroll, key, text, focus, or close events into a guest view.
    #[command(subcommand_precedence_over_arg = true)]
    Input {
        #[arg(long, global = true)]
        pid: Option<u32>,
        #[arg(long = "view", value_name = "ID", global = true)]
        view_id: Option<u64>,
        #[arg(value_name = "APP", required_unless_present = "view_id")]
        app: Option<String>,
        #[command(subcommand)]
        action: ExtInputAction,
    },
    /// Set per-view CDP-style emulation overrides (`--ignore-input`, `--focus`, `--in-sight`).
    #[command(group(
        ArgGroup::new("override")
            .args(["ignore_input", "focus", "in_sight"])
            .required(true)
            .multiple(true)
    ))]
    Emulate {
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long = "view", value_name = "ID")]
        view_id: Option<u64>,
        #[arg(value_name = "APP", required_unless_present = "view_id")]
        app: Option<String>,
        /// Ignore physical user pointer/key/IME input (`true` or `false`).
        #[arg(long, value_name = "BOOL")]
        ignore_input: Option<bool>,
        /// Override guest focus state (`true`, `false`, or `auto`).
        #[arg(long, value_enum, value_name = "STATE")]
        focus: Option<TriState>,
        /// Override guest visibility/occlusion gating (`true`, `false`, or `auto`).
        #[arg(long, value_enum, value_name = "STATE")]
        in_sight: Option<TriState>,
    },
    /// Call any registered host or Waft service extension method directly.
    Call {
        #[arg(long)]
        pid: Option<u32>,
        method: String,
        #[arg(value_name = "KEY=VALUE", value_parser = parse_call_pair)]
        params: Vec<(String, String)>,
    },
}

/// Parses CLI arguments (excluding argv[0]) via `clap`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<ParseOutcome, String> {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => match err.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                return Ok(ParseOutcome::Help(err.to_string()));
            }
            _ => return Err(err.to_string()),
        },
    };

    let Some(sub) = cli.command else {
        let help = Cli::command().render_help().to_string();
        return Ok(ParseOutcome::Help(help));
    };

    let cmd = match sub {
        CliSubcommand::Run(r) => {
            let mut mounts = r.ro;
            mounts.extend(r.rw);
            Command::Run(RunConfig {
                target: r.target,
                packages_dir: r.packages,
                allow: r
                    .allow
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect(),
                mounts,
                env_vars: r.env,
                guest_args: r.guest_args,
                revoke_after_ms: r.revoke_after,
                verbose: r.verbose,
            })
        }
        CliSubcommand::Pack(p) => Command::Pack(PackConfig {
            src_dir: p.src_dir,
            output: p.output,
        }),
        CliSubcommand::Install(i) => Command::Install(InstallConfig {
            target: i.target,
            source: i.source,
            packages_dir: i.packages,
        }),
        CliSubcommand::Uninstall(u) => Command::Uninstall(UninstallConfig {
            id: u.id,
            packages_dir: u.packages,
        }),
        CliSubcommand::List(l) => Command::List(ListConfig {
            packages_dir: l.packages,
        }),
        CliSubcommand::Source(s) => Command::Source(match s.action {
            None | Some(SourceSubcommand::List) => SourceCommand::List,
            Some(SourceSubcommand::Add { url }) => SourceCommand::Add(url),
            Some(SourceSubcommand::Remove { url }) => SourceCommand::Remove(url),
        }),
        CliSubcommand::Repo(r) => Command::Repo(match r.action {
            RepoSubcommand::Index { dir } => RepoCommand::Index { dir },
            RepoSubcommand::Serve { dir, bind, port } => RepoCommand::Serve { dir, bind, port },
        }),
        CliSubcommand::Ext(e) => Command::Ext(match e.action {
            None => ExtCommand::List { json: false },
            Some(ExtSubcommand::List { json }) => ExtCommand::List { json },
            Some(ExtSubcommand::Ps {
                pid,
                app_flag,
                app_pos,
                json,
            }) => ExtCommand::Ps {
                pid,
                app: app_flag.or(app_pos),
                json,
            },
            Some(ExtSubcommand::Logs {
                pid,
                app,
                tail,
                json,
            }) => ExtCommand::Logs {
                pid,
                app,
                tail,
                json,
            },
            Some(ExtSubcommand::Screenshot {
                pid,
                view_id,
                app,
                out,
            }) => ExtCommand::Screenshot {
                pid,
                app,
                view_id,
                out,
            },
            Some(ExtSubcommand::Input {
                pid,
                view_id,
                app,
                action,
            }) => ExtCommand::Input {
                pid,
                app,
                view_id,
                action,
            },
            Some(ExtSubcommand::Emulate {
                pid,
                view_id,
                app,
                ignore_input,
                focus,
                in_sight,
            }) => ExtCommand::Emulate {
                pid,
                app,
                view_id,
                ignore_input,
                focus,
                in_sight,
            },
            Some(ExtSubcommand::Call {
                pid,
                method,
                params,
            }) => ExtCommand::Call {
                pid,
                method,
                params: params.into_iter().collect(),
            },
        }),
    };

    Ok(ParseOutcome::Command(cmd))
}

fn parse_ro_mount(raw: &str) -> Result<MountArg, String> {
    parse_mount(raw, "--ro", DirRights::READ_ONLY)
}

fn parse_rw_mount(raw: &str) -> Result<MountArg, String> {
    parse_mount(raw, "--rw", DirRights::READ_WRITE)
}

fn parse_mount(raw: &str, flag: &str, rights: DirRights) -> Result<MountArg, String> {
    let (guest_path, host_path) = split_pair(raw, flag)?;
    Ok(MountArg {
        guest_path,
        host_path: PathBuf::from(host_path),
        rights,
    })
}

fn parse_env_pair(raw: &str) -> Result<(String, String), String> {
    split_pair(raw, "--env")
}

fn parse_call_pair(raw: &str) -> Result<(String, String), String> {
    split_pair(raw, "ext call")
}

fn split_pair(raw: &str, flag: &str) -> Result<(String, String), String> {
    let (left, right) = raw
        .split_once('=')
        .ok_or_else(|| format!("{flag} expects LEFT=RIGHT, got `{raw}`"))?;
    if left.is_empty() || right.is_empty() {
        return Err(format!("{flag} expects non-empty LEFT=RIGHT, got `{raw}`"));
    }
    Ok((left.to_owned(), right.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn expect_cmd(items: &[&str]) -> Command {
        match parse_args(vec_s(items)).unwrap() {
            ParseOutcome::Command(cmd) => cmd,
            ParseOutcome::Help(text) => panic!("expected command, got help:\n{text}"),
        }
    }

    #[test]
    fn parses_install_source_and_repo_subcommands() {
        assert_eq!(
            expect_cmd(&["install", "zed", "--source", "192.168.1.10:8080"]),
            Command::Install(InstallConfig {
                target: "zed".to_owned(),
                source: Some("192.168.1.10:8080".to_owned()),
                packages_dir: None,
            })
        );
        assert_eq!(
            expect_cmd(&["source", "add", "list.waos.app"]),
            Command::Source(SourceCommand::Add("list.waos.app".to_owned()))
        );
        assert_eq!(
            expect_cmd(&["repo", "serve", "dist", "--port", "9090"]),
            Command::Repo(RepoCommand::Serve {
                dir: PathBuf::from("dist"),
                bind: "0.0.0.0".to_owned(),
                port: 9090,
            })
        );
        assert!(is_cli_subcommand("install"));
        assert!(is_cli_subcommand("repo"));
        assert!(is_cli_subcommand("ext"));
        assert!(!is_cli_subcommand("--phone"));
        assert!(!is_cli_subcommand("dist/zed.wasm"));
    }

    #[test]
    fn parses_ext_subcommands_including_negative_scroll_and_view_target() {
        assert_eq!(
            expect_cmd(&["ext", "list", "--json"]),
            Command::Ext(ExtCommand::List { json: true })
        );
        assert_eq!(
            expect_cmd(&["ext", "screenshot", "zed", "--out", "/tmp/zed.png"]),
            Command::Ext(ExtCommand::Screenshot {
                pid: None,
                app: Some("zed".to_owned()),
                view_id: None,
                out: PathBuf::from("/tmp/zed.png"),
            })
        );
        assert_eq!(
            expect_cmd(&["ext", "input", "zed", "click", "120", "240"]),
            Command::Ext(ExtCommand::Input {
                pid: None,
                app: Some("zed".to_owned()),
                view_id: None,
                action: ExtInputAction::Click { x: 120.0, y: 240.0 },
            })
        );
        assert_eq!(
            expect_cmd(&[
                "ext", "input", "--view", "3", "scroll", "10", "20", "0", "-120"
            ]),
            Command::Ext(ExtCommand::Input {
                pid: None,
                app: None,
                view_id: Some(3),
                action: ExtInputAction::Scroll {
                    x: 10.0,
                    y: 20.0,
                    dx: 0.0,
                    dy: -120.0,
                },
            })
        );
        assert_eq!(
            expect_cmd(&[
                "ext",
                "emulate",
                "zed",
                "--ignore-input",
                "true",
                "--focus",
                "true",
                "--in-sight",
                "auto",
            ]),
            Command::Ext(ExtCommand::Emulate {
                pid: None,
                app: Some("zed".to_owned()),
                view_id: None,
                ignore_input: Some(true),
                focus: Some(TriState::True),
                in_sight: Some(TriState::Auto),
            })
        );
        // `ext emulate` requires at least one override flag.
        assert!(parse_args(vec_s(&["ext", "emulate", "zed"])).is_err());
    }

    #[test]
    fn parses_run_mounts_env_and_trailing_guest_args() {
        assert_eq!(
            expect_cmd(&[
                "run",
                "rg.wasm",
                "--ro",
                "/work=.",
                "--env",
                "FOO=bar",
                "--allow",
                "a,b",
                "--",
                "--version",
                "-n",
            ]),
            Command::Run(RunConfig {
                target: "rg.wasm".to_owned(),
                packages_dir: None,
                allow: vec!["a".to_owned(), "b".to_owned()],
                mounts: vec![MountArg {
                    guest_path: "/work".to_owned(),
                    host_path: PathBuf::from("."),
                    rights: DirRights::READ_ONLY,
                }],
                env_vars: vec![("FOO".to_owned(), "bar".to_owned())],
                guest_args: vec!["--version".to_owned(), "-n".to_owned()],
                revoke_after_ms: None,
                verbose: false,
            })
        );
    }
}
