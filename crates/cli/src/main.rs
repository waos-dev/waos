use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waos_bridge_wasi_cli::{HostStderr, HostStdout, OutputSink, STDERR_SERVICE, STDOUT_SERVICE};
use waos_files::{DirRights, HostDirectory};
use waos_kernel::ExitStatus;
use waos_runtime::{AppSpec, Runtime};

struct RunArgs {
    wasm_path: PathBuf,
    mounts: Vec<(String, PathBuf, DirRights)>,
    env_vars: Vec<(String, String)>,
    guest_args: Vec<String>,
    revoke_after_ms: Option<u64>,
    verbose: bool,
}

fn print_usage() {
    eprintln!(
        "\
Usage:
  waos run <component.wasm> [OPTIONS] [-- <guest-args>...]

Options:
  --ro <guest_path>=<host_path>   Mount host directory read-only (repeatable)
  --rw <guest_path>=<host_path>   Mount host directory read-write (repeatable)
  --env <KEY=VALUE>               Pass environment variable (repeatable)
  --revoke-after <ms>             Revoke all mounts after N ms (live revocation demo)
  -v, --verbose                   Print assembled capability spec before running
  -h, --help                      Show this help message"
    );
}

fn parse_pair(raw: &str, flag: &str) -> Result<(String, String), String> {
    let (left, right) = raw
        .split_once('=')
        .ok_or_else(|| format!("{flag} expects LEFT=RIGHT, got `{raw}`"))?;
    if left.is_empty() || right.is_empty() {
        return Err(format!("{flag} expects non-empty LEFT=RIGHT, got `{raw}`"));
    }
    Ok((left.to_owned(), right.to_owned()))
}

fn parse_args() -> Result<Option<RunArgs>, String> {
    let mut iter = std::env::args().skip(1);
    let Some(cmd) = iter.next() else {
        print_usage();
        return Ok(None);
    };
    if cmd == "-h" || cmd == "--help" {
        print_usage();
        return Ok(None);
    }
    if cmd != "run" {
        return Err(format!("unknown subcommand `{cmd}` (expected `run`)"));
    }

    let mut wasm_path: Option<PathBuf> = None;
    let mut mounts = Vec::new();
    let mut env_vars = Vec::new();
    let mut guest_args = Vec::new();
    let mut revoke_after_ms = None;
    let mut verbose = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "-v" | "--verbose" => verbose = true,
            "--ro" => {
                let raw = iter.next().ok_or("--ro requires <guest>=<host>")?;
                let (guest, host) = parse_pair(&raw, "--ro")?;
                mounts.push((guest, PathBuf::from(host), DirRights::READ_ONLY));
            }
            "--rw" => {
                let raw = iter.next().ok_or("--rw requires <guest>=<host>")?;
                let (guest, host) = parse_pair(&raw, "--rw")?;
                mounts.push((guest, PathBuf::from(host), DirRights::READ_WRITE));
            }
            "--env" => {
                let raw = iter.next().ok_or("--env requires KEY=VALUE")?;
                env_vars.push(parse_pair(&raw, "--env")?);
            }
            "--revoke-after" => {
                let raw = iter.next().ok_or("--revoke-after requires milliseconds")?;
                let ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid milliseconds `{raw}`"))?;
                revoke_after_ms = Some(ms);
            }
            "--" => {
                guest_args.extend(iter);
                break;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            other => {
                if wasm_path.is_none() {
                    wasm_path = Some(PathBuf::from(other));
                } else {
                    guest_args.push(other.to_owned());
                }
            }
        }
    }

    let wasm_path = wasm_path.ok_or("missing <component.wasm> path")?;
    Ok(Some(RunArgs {
        wasm_path,
        mounts,
        env_vars,
        guest_args,
        revoke_after_ms,
        verbose,
    }))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            print_usage();
            return ExitCode::from(2);
        }
    };

    match run(args).await {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: RunArgs) -> Result<ExitCode, String> {
    let bytes = std::fs::read(&args.wasm_path)
        .map_err(|e| format!("failed to read {}: {e}", args.wasm_path.display()))?;

    let runtime = Runtime::new(tokio::runtime::Handle::current())
        .map_err(|e| format!("failed to initialize WaOS runtime: {e:#}"))?;
    let program = runtime
        .compile(&bytes)
        .map_err(|e| format!("failed to compile component: {e}"))?;

    let app_name = args
        .wasm_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .to_owned();

    let stdout_sink: Arc<dyn OutputSink> = Arc::new(HostStdout);
    let stderr_sink: Arc<dyn OutputSink> = Arc::new(HostStderr);

    let mut spec = AppSpec::new(&app_name)
        .service(STDOUT_SERVICE, stdout_sink)
        .service(STDERR_SERVICE, stderr_sink);

    for (guest_path, host_path, rights) in &args.mounts {
        let dir = HostDirectory::open(host_path)
            .map_err(|e| format!("failed to open mount {}: {e}", host_path.display()))?;
        spec = spec.mount(guest_path.clone(), Arc::new(dir), *rights);
    }
    for (k, v) in &args.env_vars {
        spec = spec.env_var(k.clone(), v.clone());
    }
    spec = spec.arg(app_name.clone());
    for a in &args.guest_args {
        spec = spec.arg(a.clone());
    }

    if args.verbose {
        eprintln!("[waos] launching `{app_name}` ({})", args.wasm_path.display());
        for (guest, host, rights) in &args.mounts {
            let mode = if rights.mutate { "rw" } else { "ro" };
            eprintln!("[waos]   mount {guest} -> {} ({mode})", host.display());
        }
        if !args.env_vars.is_empty() {
            eprintln!("[waos]   env: {:?}", args.env_vars);
        }
        if !args.guest_args.is_empty() {
            eprintln!("[waos]   args: {:?}", args.guest_args);
        }
    }

    let instance = Arc::new(
        runtime
            .launch(&program, spec)
            .map_err(|e| format!("failed to launch `{app_name}`: {e}"))?,
    );

    if let Some(ms) = args.revoke_after_ms {
        let inst = instance.clone();
        let verbose = args.verbose;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            if verbose {
                eprintln!("[waos] revoking all capabilities after {ms}ms");
            }
            inst.revoke_all();
        });
    }

    match instance.wait().await {
        ExitStatus::Exited(code) => {
            if args.verbose {
                eprintln!("[waos] `{app_name}` exited with code {code}");
            }
            Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
        }
        ExitStatus::Killed => {
            eprintln!("[waos] `{app_name}` was killed");
            Ok(ExitCode::from(137))
        }
        ExitStatus::Crashed(reason) => {
            eprintln!("[waos] `{app_name}` crashed: {reason}");
            Ok(ExitCode::FAILURE)
        }
    }
}
