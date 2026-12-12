mod args;
mod prompter;

use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waos_boot::{LaunchSpec, System};
use waos_cap_clocks::HostClock;
use waos_cap_files::{DirHandle, HostDirectory};
use waos_cap_packages::{DirPackageStore, WAPK_EXTENSION, pack_directory};
use waos_cap_permissions::AllowListPrompter;
use waos_cap_random::HostRandom;
use waos_cap_terminal::HostTerminal;
use waos_kernel::{ExitStatus, RevokeGate};

use args::{Command, PackConfig, RunConfig};
use prompter::TerminalPrompter;

#[tokio::main]
async fn main() -> ExitCode {
    match args::parse() {
        Ok(Command::Help) => {
            args::print_usage();
            ExitCode::SUCCESS
        }
        Ok(Command::Run(config)) => execute_or_report(config).await,
        Ok(Command::Pack(config)) => pack_or_report(config),
        Err(msg) => {
            eprintln!("error: {msg}");
            args::print_usage();
            ExitCode::from(2)
        }
    }
}

fn pack_or_report(config: PackConfig) -> ExitCode {
    let out_path = match config.output {
        Some(path) => path,
        None => {
            let name = config
                .src_dir
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("package");
            PathBuf::from(format!("{name}.{WAPK_EXTENSION}"))
        }
    };
    match pack_directory(&config.src_dir, &out_path) {
        Ok(manifest) => {
            eprintln!(
                "packed `{}` ({}) -> {}",
                manifest.name,
                manifest.id,
                out_path.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn execute_or_report(config: RunConfig) -> ExitCode {
    match run_target(config).await {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

async fn run_target(config: RunConfig) -> Result<ExitCode, String> {
    let system = boot_system(&config)?;
    let name = derive_process_name(&config.target);
    let gate = RevokeGate::new();
    let spec = build_launch_spec(&name, &config, &gate)?;

    if config.verbose {
        print_launch_summary(&name, &config);
    }
    if let Some(ms) = config.revoke_after_ms {
        schedule_revocation(gate, ms, config.verbose);
    }

    let spawned = system.launch(&config.target, spec).await?;
    let status = spawned.wait().await;
    Ok(map_exit_status(&name, status, config.verbose))
}

fn default_code_cache_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(".waos")
        .join("code-cache")
}

fn boot_system(config: &RunConfig) -> Result<System, String> {
    let clock = Arc::new(HostClock::new());
    let mut builder = System::builder(tokio::runtime::Handle::current())
        .with_code_cache(default_code_cache_dir())
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(HostRandom))
        .with_prompter(Arc::new(AllowListPrompter::new(
            config.allow.clone(),
            Arc::new(TerminalPrompter),
        )));

    if let Some(dir) = &config.packages_dir {
        let host_dir = HostDirectory::open(dir)
            .map_err(|e| format!("failed to open package directory {}: {e}", dir.display()))?;
        builder = builder.with_packages(Arc::new(DirPackageStore::new(Arc::new(host_dir))));
    }

    builder.build()
}

fn build_launch_spec(
    name: &str,
    config: &RunConfig,
    gate: &RevokeGate,
) -> Result<LaunchSpec, String> {
    let mut spec = LaunchSpec::new(name);
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        spec = spec.with_terminal(Arc::new(HostTerminal::new()));
    }
    for mount in &config.mounts {
        let dir = HostDirectory::open(&mount.host_path)
            .map_err(|e| format!("failed to open mount {}: {e}", mount.host_path.display()))?;
        let cap = DirHandle::new(Arc::new(dir), mount.rights, gate.child().token());
        spec = spec.with_mount(&mount.guest_path, cap);
    }
    for (k, v) in &config.env_vars {
        spec = spec.with_env_var(k, v);
    }
    for arg in &config.guest_args {
        spec = spec.with_arg(arg);
    }
    if config.packages_dir.is_some() {
        for cap in &config.allow {
            spec = spec.with_capability(cap);
        }
    }
    Ok(spec)
}

fn derive_process_name(target: &str) -> String {
    if let Some(pkg) = target.strip_prefix("pkg://") {
        return pkg.to_owned();
    }
    Path::new(target)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .to_owned()
}

fn print_launch_summary(name: &str, config: &RunConfig) {
    eprintln!("[waos] launching `{name}` ({})", config.target);
    if let Some(dir) = &config.packages_dir {
        eprintln!("[waos]   packages: {}", dir.display());
    }
    if !config.allow.is_empty() {
        eprintln!("[waos]   allow: {:?}", config.allow);
    }
    for mount in &config.mounts {
        let mode = if mount.rights.mutate { "rw" } else { "ro" };
        eprintln!(
            "[waos]   mount {} -> {} ({mode})",
            mount.guest_path,
            mount.host_path.display()
        );
    }
    if !config.env_vars.is_empty() {
        eprintln!("[waos]   env: {:?}", config.env_vars);
    }
    if !config.guest_args.is_empty() {
        eprintln!("[waos]   args: {:?}", config.guest_args);
    }
}

fn schedule_revocation(gate: RevokeGate, delay_ms: u64, verbose: bool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if verbose {
            eprintln!("[waos] revoking all capabilities after {delay_ms}ms");
        }
        gate.revoke();
    });
}

fn map_exit_status(name: &str, status: ExitStatus, verbose: bool) -> ExitCode {
    match status {
        ExitStatus::Exited(code) => {
            if verbose {
                eprintln!("[waos] `{name}` exited with code {code}");
            }
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        ExitStatus::Killed => {
            eprintln!("[waos] `{name}` was killed");
            ExitCode::from(137)
        }
        ExitStatus::Crashed(reason) => {
            eprintln!("[waos] `{name}` crashed: {reason}");
            ExitCode::FAILURE
        }
    }
}
