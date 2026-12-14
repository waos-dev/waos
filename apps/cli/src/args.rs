//! Command-line argument parsing for `waos`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use waos_cap_files::DirRights;

/// Subcommands handled directly by the headless CLI without initializing GUI/Waft.
pub const CLI_SUBCOMMANDS: &[&str] = &[
    "run",
    "pack",
    "install",
    "uninstall",
    "list",
    "source",
    "repo",
    "ext",
    "help",
    "-h",
    "--help",
];

/// Returns `true` when `first_arg` belongs to the headless CLI rather than GUI launch flags.
pub fn is_cli_subcommand(first_arg: &str) -> bool {
    CLI_SUBCOMMANDS.contains(&first_arg)
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Help,
    Run(RunConfig),
    Pack(PackConfig),
    Install(InstallConfig),
    Uninstall(UninstallConfig),
    List(ListConfig),
    Source(SourceCommand),
    Repo(RepoCommand),
    Ext(ExtCommand),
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
}

#[derive(Debug, PartialEq)]
pub enum ExtInputAction {
    Focus,
    Close,
    Move {
        x: f64,
        y: f64,
    },
    Click {
        x: f64,
        y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    Key {
        logical: String,
        text: Option<String>,
    },
    Type {
        text: String,
    },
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

#[derive(Debug, PartialEq, Eq)]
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

pub fn print_usage() {
    eprintln!(
        "\
Usage:
  waos [--phone] [--tabs|--multi-task] [--packages <dir>] [--open <app>] [<app.wasm>]
  waos run <component.wasm | pkg://id[#component]> [OPTIONS] [-- <guest-args>...]
  waos pack <package-dir> [-o <out.wapk>]
  waos install <file.wapk | package-dir | url | pkg-id> [--source <url|dir>] [--packages <dir>]
  waos uninstall <pkg-id> [--packages <dir>]
  waos list [--packages <dir>]
  waos source <list | add <url|dir> | remove <url|dir>>
  waos repo index <repo-dir>
  waos repo serve <repo-dir> [--port <port>] [--bind <ip>]
  waos ext list [--json]
  waos ext ps [--app <id>] [--pid <pid>] [--json]
  waos ext logs <app> [--tail <bytes>] [--pid <pid>] [--json]
  waos ext screenshot [<app>] [--view <id>] --out <file.png> [--pid <pid>]
  waos ext input [<app>] [--view <id>] <click <x> <y> | move <x> <y> | scroll <x> <y> <dx> <dy> | key <logical> | type <text> | focus | close>
  waos ext call <ext.method> [key=value ...] [--pid <pid>]

Options (run):
  --packages <dir>                Override installed packages directory (default: ~/.waos/packages)
  --allow <cap[,cap...]>          Pre-approve capabilities without prompting (e.g. packages.read,packages.manage)
  --ro <guest_path>=<host_path>   Mount host directory read-only (repeatable)
  --rw <guest_path>=<host_path>   Mount host directory read-write (repeatable)
  --env <KEY=VALUE>               Pass environment variable (repeatable)
  --revoke-after <ms>             Revoke all mounts after N ms (live revocation demo)
  -v, --verbose                   Print assembled capability spec before running
  -h, --help                      Show this help message"
    );
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let Some(subcommand) = args.next() else {
        return Ok(Command::Help);
    };
    match subcommand.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "run" => parse_run(args),
        "pack" => parse_pack(args),
        "install" => parse_install(args),
        "uninstall" => parse_uninstall(args),
        "list" => parse_list(args),
        "source" => parse_source(args),
        "repo" => parse_repo(args),
        "ext" => parse_ext(args),
        other => Err(format!(
            "unknown subcommand `{other}` (expected `run`, `pack`, `install`, `uninstall`, `list`, `source`, `repo`, or `ext`)"
        )),
    }
}

fn parse_pack(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut src_dir: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-o" | "--output" => {
                let raw = next_value(&arg, &mut args)?;
                output = Some(PathBuf::from(raw));
            }
            other if other.starts_with('-') => return Err(format!("unknown option `{other}`")),
            positional => {
                if src_dir.is_some() {
                    return Err(format!("unexpected extra argument `{positional}`"));
                }
                src_dir = Some(PathBuf::from(positional));
            }
        }
    }
    let src_dir = src_dir.ok_or("missing <package-dir> to pack")?;
    Ok(Command::Pack(PackConfig { src_dir, output }))
}

fn parse_install(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut target: Option<String> = None;
    let mut source: Option<String> = None;
    let mut packages_dir: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--source" => source = Some(next_value("--source", &mut args)?),
            "--packages" => {
                packages_dir = Some(PathBuf::from(next_value("--packages", &mut args)?))
            }
            other if other.starts_with('-') => return Err(format!("unknown option `{other}`")),
            positional => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{positional}`"));
                }
                target = Some(positional.to_owned());
            }
        }
    }
    let target = target.ok_or("missing <file.wapk | package-dir | url | pkg-id> to install")?;
    Ok(Command::Install(InstallConfig {
        target,
        source,
        packages_dir,
    }))
}

fn parse_uninstall(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut id: Option<String> = None;
    let mut packages_dir: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--packages" => {
                packages_dir = Some(PathBuf::from(next_value("--packages", &mut args)?))
            }
            other if other.starts_with('-') => return Err(format!("unknown option `{other}`")),
            positional => {
                if id.is_some() {
                    return Err(format!("unexpected extra argument `{positional}`"));
                }
                id = Some(positional.to_owned());
            }
        }
    }
    let id = id.ok_or("missing <pkg-id> to uninstall")?;
    Ok(Command::Uninstall(UninstallConfig { id, packages_dir }))
}

fn parse_list(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut packages_dir: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--packages" => {
                packages_dir = Some(PathBuf::from(next_value("--packages", &mut args)?))
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    Ok(Command::List(ListConfig { packages_dir }))
}

fn parse_source(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(action) = args.next() else {
        return Ok(Command::Source(SourceCommand::List));
    };
    match action.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "list" => Ok(Command::Source(SourceCommand::List)),
        "add" => {
            let url = next_value("source add", &mut args)?;
            Ok(Command::Source(SourceCommand::Add(url)))
        }
        "remove" | "rm" => {
            let url = next_value("source remove", &mut args)?;
            Ok(Command::Source(SourceCommand::Remove(url)))
        }
        other => Err(format!(
            "unknown `source` subcommand `{other}` (expected `list`, `add`, or `remove`)"
        )),
    }
}

fn parse_repo(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(action) = args.next() else {
        return Err("missing `repo` subcommand (expected `index` or `serve`)".to_owned());
    };
    match action.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "index" => {
            let dir = next_value("repo index", &mut args)?;
            Ok(Command::Repo(RepoCommand::Index {
                dir: PathBuf::from(dir),
            }))
        }
        "serve" => {
            let mut dir: Option<PathBuf> = None;
            let mut bind = "0.0.0.0".to_owned();
            let mut port: u16 = 8080;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "--port" | "-p" => {
                        let raw = next_value(&arg, &mut args)?;
                        port = raw
                            .parse::<u16>()
                            .map_err(|_| format!("invalid port `{raw}`"))?;
                    }
                    "--bind" => {
                        bind = next_value("--bind", &mut args)?;
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option `{other}`"));
                    }
                    positional => {
                        if dir.is_some() {
                            return Err(format!("unexpected extra argument `{positional}`"));
                        }
                        dir = Some(PathBuf::from(positional));
                    }
                }
            }
            let dir = dir.ok_or("missing <repo-dir> for `repo serve`")?;
            Ok(Command::Repo(RepoCommand::Serve { dir, bind, port }))
        }
        other => Err(format!(
            "unknown `repo` subcommand `{other}` (expected `index` or `serve`)"
        )),
    }
}

fn parse_ext(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let Some(action) = args.next() else {
        return Ok(Command::Ext(ExtCommand::List { json: false }));
    };
    match action.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "list" => {
            let mut json = false;
            for arg in args {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "--json" => json = true,
                    other => return Err(format!("unexpected option `{other}` for `ext list`")),
                }
            }
            Ok(Command::Ext(ExtCommand::List { json }))
        }
        "call" => {
            let mut pid = None;
            let mut method: Option<String> = None;
            let mut params = BTreeMap::new();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "--pid" => {
                        pid = Some(parse_u32("--pid", &next_value("--pid", &mut args)?)?);
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option `{other}`"));
                    }
                    positional => {
                        if method.is_none() {
                            method = Some(positional.to_owned());
                        } else {
                            let (k, v) = split_pair(positional, "ext call")?;
                            params.insert(k, v);
                        }
                    }
                }
            }
            let method = method.ok_or("missing <ext.method> for `ext call`")?;
            Ok(Command::Ext(ExtCommand::Call {
                pid,
                method,
                params,
            }))
        }
        "ps" => {
            let mut pid = None;
            let mut app = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "--pid" => {
                        pid = Some(parse_u32("--pid", &next_value("--pid", &mut args)?)?);
                    }
                    "--app" => app = Some(next_value("--app", &mut args)?),
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option `{other}`"));
                    }
                    positional => {
                        if app.is_some() {
                            return Err(format!("unexpected extra argument `{positional}`"));
                        }
                        app = Some(positional.to_owned());
                    }
                }
            }
            Ok(Command::Ext(ExtCommand::Ps { pid, app, json }))
        }
        "logs" => {
            let mut pid = None;
            let mut app = None;
            let mut tail = None;
            let mut json = false;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "--pid" => {
                        pid = Some(parse_u32("--pid", &next_value("--pid", &mut args)?)?);
                    }
                    "--tail" => {
                        let raw = next_value("--tail", &mut args)?;
                        tail = Some(
                            raw.parse::<usize>()
                                .map_err(|_| format!("invalid byte count `{raw}`"))?,
                        );
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option `{other}`"));
                    }
                    positional => {
                        if app.is_some() {
                            return Err(format!("unexpected extra argument `{positional}`"));
                        }
                        app = Some(positional.to_owned());
                    }
                }
            }
            let app = app.ok_or("missing <app> for `ext logs`")?;
            Ok(Command::Ext(ExtCommand::Logs {
                pid,
                app,
                tail,
                json,
            }))
        }
        "screenshot" => {
            let mut pid = None;
            let mut app = None;
            let mut view_id = None;
            let mut out: Option<PathBuf> = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "--pid" => {
                        pid = Some(parse_u32("--pid", &next_value("--pid", &mut args)?)?);
                    }
                    "--view" => {
                        view_id = Some(parse_u64("--view", &next_value("--view", &mut args)?)?);
                    }
                    "-o" | "--out" => {
                        out = Some(PathBuf::from(next_value(&arg, &mut args)?));
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option `{other}`"));
                    }
                    positional => {
                        if app.is_some() {
                            return Err(format!("unexpected extra argument `{positional}`"));
                        }
                        app = Some(positional.to_owned());
                    }
                }
            }
            if app.is_none() && view_id.is_none() {
                return Err("`ext screenshot` requires <app> or --view <id>".to_owned());
            }
            let out = out.ok_or("missing --out <file.png> for `ext screenshot`")?;
            Ok(Command::Ext(ExtCommand::Screenshot {
                pid,
                app,
                view_id,
                out,
            }))
        }
        "input" => parse_ext_input(args),
        other => Err(format!(
            "unknown `ext` subcommand `{other}` (expected `list`, `call`, `ps`, `logs`, `screenshot`, or `input`)"
        )),
    }
}

fn parse_ext_input(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut pid = None;
    let mut app = None;
    let mut view_id = None;
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        if rest.is_empty() {
            match arg.as_str() {
                "-h" | "--help" => return Ok(Command::Help),
                "--pid" => {
                    pid = Some(parse_u32("--pid", &next_value("--pid", &mut args)?)?);
                    continue;
                }
                "--view" => {
                    view_id = Some(parse_u64("--view", &next_value("--view", &mut args)?)?);
                    continue;
                }
                _ => {}
            }
        }
        rest.push(arg);
    }

    let mut it = rest.into_iter().peekable();
    if view_id.is_none() {
        let first = it
            .next()
            .ok_or("`ext input` requires <app> (or --view <id>) and an action")?;
        app = Some(first);
    }
    let kind = it.next().ok_or(
        "missing input action (`click`, `move`, `scroll`, `key`, `type`, `focus`, `close`)",
    )?;
    let action = match kind.as_str() {
        "focus" => ExtInputAction::Focus,
        "close" => ExtInputAction::Close,
        "move" => {
            let x = parse_f64("x", &next_value("move x", &mut it)?)?;
            let y = parse_f64("y", &next_value("move y", &mut it)?)?;
            ExtInputAction::Move { x, y }
        }
        "click" => {
            let x = parse_f64("x", &next_value("click x", &mut it)?)?;
            let y = parse_f64("y", &next_value("click y", &mut it)?)?;
            ExtInputAction::Click { x, y }
        }
        "scroll" => {
            let x = parse_f64("x", &next_value("scroll x", &mut it)?)?;
            let y = parse_f64("y", &next_value("scroll y", &mut it)?)?;
            let dx = parse_f64("dx", &next_value("scroll dx", &mut it)?)?;
            let dy = parse_f64("dy", &next_value("scroll dy", &mut it)?)?;
            ExtInputAction::Scroll { x, y, dx, dy }
        }
        "key" => {
            let logical = next_value("key", &mut it)?;
            let mut text = None;
            while let Some(opt) = it.next() {
                if opt == "--text" {
                    text = Some(next_value("--text", &mut it)?);
                } else {
                    return Err(format!("unexpected option `{opt}` for `ext input key`"));
                }
            }
            ExtInputAction::Key { logical, text }
        }
        "type" => {
            let text = next_value("type", &mut it)?;
            ExtInputAction::Type { text }
        }
        other => return Err(format!("unknown input action `{other}`")),
    };
    Ok(Command::Ext(ExtCommand::Input {
        pid,
        app,
        view_id,
        action,
    }))
}

fn parse_u32(flag: &str, raw: &str) -> Result<u32, String> {
    raw.parse::<u32>()
        .map_err(|_| format!("invalid integer for {flag}: `{raw}`"))
}

fn parse_u64(flag: &str, raw: &str) -> Result<u64, String> {
    raw.parse::<u64>()
        .map_err(|_| format!("invalid integer for {flag}: `{raw}`"))
}

fn parse_f64(name: &str, raw: &str) -> Result<f64, String> {
    raw.parse::<f64>()
        .map_err(|_| format!("invalid number for {name}: `{raw}`"))
}

fn parse_run(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut builder = RunConfigBuilder::default();
    while let Some(arg) = args.next() {
        if arg == "-h" || arg == "--help" {
            return Ok(Command::Help);
        }
        if arg == "--" {
            builder.guest_args.extend(args);
            break;
        }
        builder.apply(arg, &mut args)?;
    }
    builder.finish().map(Command::Run)
}

#[derive(Default)]
struct RunConfigBuilder {
    target: Option<String>,
    packages_dir: Option<PathBuf>,
    allow: Vec<String>,
    mounts: Vec<MountArg>,
    env_vars: Vec<(String, String)>,
    guest_args: Vec<String>,
    revoke_after_ms: Option<u64>,
    verbose: bool,
}

impl RunConfigBuilder {
    fn apply(
        &mut self,
        arg: String,
        rest: &mut impl Iterator<Item = String>,
    ) -> Result<(), String> {
        match arg.as_str() {
            "-v" | "--verbose" => self.verbose = true,
            "--packages" => {
                let raw = next_value("--packages", rest)?;
                self.packages_dir = Some(PathBuf::from(raw));
            }
            "--allow" => {
                let raw = next_value("--allow", rest)?;
                for cap in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    self.allow.push(cap.to_owned());
                }
            }
            "--ro" => self.push_mount("--ro", DirRights::READ_ONLY, rest)?,
            "--rw" => self.push_mount("--rw", DirRights::READ_WRITE, rest)?,
            "--env" => {
                let raw = next_value("--env", rest)?;
                self.env_vars.push(split_pair(&raw, "--env")?);
            }
            "--revoke-after" => {
                let raw = next_value("--revoke-after", rest)?;
                let ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid milliseconds `{raw}`"))?;
                self.revoke_after_ms = Some(ms);
            }
            other if other.starts_with('-') => return Err(format!("unknown option `{other}`")),
            positional => self.push_positional(positional),
        }
        Ok(())
    }

    fn push_mount(
        &mut self,
        flag: &str,
        rights: DirRights,
        rest: &mut impl Iterator<Item = String>,
    ) -> Result<(), String> {
        let raw = next_value(flag, rest)?;
        let (guest_path, host_path) = split_pair(&raw, flag)?;
        self.mounts.push(MountArg {
            guest_path,
            host_path: PathBuf::from(host_path),
            rights,
        });
        Ok(())
    }

    fn push_positional(&mut self, value: &str) {
        if self.target.is_none() {
            self.target = Some(value.to_owned());
        } else {
            self.guest_args.push(value.to_owned());
        }
    }

    fn finish(self) -> Result<RunConfig, String> {
        let target = self
            .target
            .ok_or("missing <component.wasm | pkg://id[#component]> target")?;
        Ok(RunConfig {
            target,
            packages_dir: self.packages_dir,
            allow: self.allow,
            mounts: self.mounts,
            env_vars: self.env_vars,
            guest_args: self.guest_args,
            revoke_after_ms: self.revoke_after_ms,
            verbose: self.verbose,
        })
    }
}

fn next_value(flag: &str, rest: &mut impl Iterator<Item = String>) -> Result<String, String> {
    rest.next()
        .ok_or_else(|| format!("{flag} requires a value"))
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

    #[test]
    fn parses_install_source_and_repo_subcommands() {
        assert_eq!(
            parse_args(vec_s(&["install", "zed", "--source", "192.168.1.10:8080"])).unwrap(),
            Command::Install(InstallConfig {
                target: "zed".to_owned(),
                source: Some("192.168.1.10:8080".to_owned()),
                packages_dir: None,
            })
        );
        assert_eq!(
            parse_args(vec_s(&["source", "add", "list.waos.app"])).unwrap(),
            Command::Source(SourceCommand::Add("list.waos.app".to_owned()))
        );
        assert_eq!(
            parse_args(vec_s(&["repo", "serve", "dist", "--port", "9090"])).unwrap(),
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

        assert_eq!(
            parse_args(vec_s(&["ext", "list", "--json"])).unwrap(),
            Command::Ext(ExtCommand::List { json: true })
        );
        assert_eq!(
            parse_args(vec_s(&[
                "ext",
                "screenshot",
                "zed",
                "--out",
                "/tmp/zed.png"
            ]))
            .unwrap(),
            Command::Ext(ExtCommand::Screenshot {
                pid: None,
                app: Some("zed".to_owned()),
                view_id: None,
                out: PathBuf::from("/tmp/zed.png"),
            })
        );
        assert_eq!(
            parse_args(vec_s(&["ext", "input", "zed", "click", "120", "240"])).unwrap(),
            Command::Ext(ExtCommand::Input {
                pid: None,
                app: Some("zed".to_owned()),
                view_id: None,
                action: ExtInputAction::Click { x: 120.0, y: 240.0 },
            })
        );
    }
}
