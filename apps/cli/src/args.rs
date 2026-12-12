//! Command-line argument parsing for `waos`.

use std::path::PathBuf;

use waos_cap_files::DirRights;

pub enum Command {
    Help,
    Run(RunConfig),
    Pack(PackConfig),
}

pub struct PackConfig {
    pub src_dir: PathBuf,
    pub output: Option<PathBuf>,
}

pub struct MountArg {
    pub guest_path: String,
    pub host_path: PathBuf,
    pub rights: DirRights,
}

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
  waos run <component.wasm | pkg://id[#component]> [OPTIONS] [-- <guest-args>...]
  waos pack <package-dir> [-o <out.wapk>]

Options (run):
  --packages <dir>                Host directory of installed packages
  --allow <cap[,cap...]>          Pre-approve capabilities without prompting (repeatable)
  --ro <guest_path>=<host_path>   Mount host directory read-only (repeatable)
  --rw <guest_path>=<host_path>   Mount host directory read-write (repeatable)
  --env <KEY=VALUE>               Pass environment variable (repeatable)
  --revoke-after <ms>             Revoke all mounts after N ms (live revocation demo)
  -v, --verbose                   Print assembled capability spec before running
  -h, --help                      Show this help message"
    );
}

pub fn parse() -> Result<Command, String> {
    let mut args = std::env::args().skip(1);
    let Some(subcommand) = args.next() else {
        return Ok(Command::Help);
    };
    match subcommand.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "run" => parse_run(args),
        "pack" => parse_pack(args),
        other => Err(format!(
            "unknown subcommand `{other}` (expected `run` or `pack`)"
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
