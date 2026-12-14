//! Headless guest component runner (`waos run`).

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_clocks::HostClock;
use waos_cap_files::{DirHandle, HostDirectory};
use waos_cap_http::{CAP_HTTP, HostHttp};
use waos_cap_packages::{DirPackageStore, HostPackageManager};
use waos_cap_permissions::AllowListPrompter;
use waos_cap_random::HostRandom;
use waos_cap_sockets::{CAP_SOCKETS, HostSockets};
use waos_cap_terminal::{HostTerminal, Terminal};
use waos_kernel::{ExitStatus, RevokeGate};

use crate::args::RunConfig;
use crate::prompter::TerminalPrompter;
use crate::{default_packages_dir, default_state_root};

/// Baseline capabilities pre-approved for CLI runs (matching desktop defaults).
const DEFAULT_CLI_CAPABILITIES: &[&str] = &[CAP_HTTP, CAP_SOCKETS];

pub async fn run_target(config: RunConfig) -> Result<ExitCode, String> {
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

    let target = normalize_run_target(&config.target);
    let spawned = system.launch(&target, spec).await?;
    let status = spawned.wait().await;
    Ok(map_exit_status(&name, status, config.verbose))
}

fn boot_system(config: &RunConfig) -> Result<System, String> {
    let state_root = default_state_root();
    let packages_dir = config
        .packages_dir
        .clone()
        .unwrap_or_else(|| default_packages_dir(&state_root));
    std::fs::create_dir_all(&packages_dir).map_err(|e| {
        format!(
            "failed to prepare package directory {}: {e}",
            packages_dir.display()
        )
    })?;
    let host_dir = HostDirectory::open(&packages_dir).map_err(|e| {
        format!(
            "failed to open package directory {}: {e}",
            packages_dir.display()
        )
    })?;

    let clock = Arc::new(HostClock::new());
    let http = Arc::new(HostHttp::new());
    let pkg_manager = Arc::new(HostPackageManager::new(
        &state_root,
        &packages_dir,
        http.clone(),
    ));
    let mut allow = config.allow.clone();
    for &cap in DEFAULT_CLI_CAPABILITIES {
        if !allow.iter().any(|c| c == cap) {
            allow.push(cap.to_owned());
        }
    }
    System::builder(tokio::runtime::Handle::current())
        .with_code_cache(state_root.join("code-cache"))
        .with_packages(Arc::new(DirPackageStore::new(Arc::new(host_dir))))
        .with_package_manager(pkg_manager)
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(HostRandom))
        .with_sockets(Arc::new(HostSockets::new()))
        .with_http(http)
        .with_prompter(Arc::new(AllowListPrompter::new(
            allow,
            Arc::new(TerminalPrompter),
        )))
        .build()
}

fn build_launch_spec(
    name: &str,
    config: &RunConfig,
    gate: &RevokeGate,
) -> Result<LaunchSpec, String> {
    let mut spec = LaunchSpec::new(name);
    if let Some(terminal) = HostTerminal::open() {
        let terminal: Arc<dyn Terminal> = Arc::new(terminal);
        spec = spec
            .with_stdio(Stdio::host_with_terminal(Some(terminal.clone())))
            .with_terminal(terminal);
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
    // Baseline network capabilities match desktop apps; finer-grained overrides will layer on top.
    for &cap in DEFAULT_CLI_CAPABILITIES {
        spec = spec.with_capability(cap);
    }
    for cap in &config.allow {
        spec = spec.with_capability(cap);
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
        .filter(|s| !s.is_empty())
        .unwrap_or("guest")
        .to_owned()
}

fn print_launch_summary(name: &str, config: &RunConfig) {
    eprintln!("[waos] launching `{name}` ({})", config.target);
    for mount in &config.mounts {
        eprintln!(
            "[waos]   mount {} -> {} ({:?})",
            mount.guest_path,
            mount.host_path.display(),
            mount.rights
        );
    }
    if !config.allow.is_empty() {
        eprintln!("[waos]   pre-approved: {}", config.allow.join(", "));
    }
}

fn schedule_revocation(gate: RevokeGate, ms: u64, verbose: bool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        if verbose {
            eprintln!("[waos] revoking all mounts after {ms}ms");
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
            ExitCode::from(code.min(255) as u8)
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

/// Allows users to invoke installed packages cleanly as `waos run rg` or `waos run ripgrep`
/// (in addition to `waos run pkg://waos.app/ripgrep` and `waos run ./app.wasm`).
fn normalize_run_target(target: &str) -> String {
    if target.contains("://") {
        return target.to_owned();
    }
    let path = Path::new(target);
    let looks_like_file = target.starts_with('/')
        || target.starts_with("./")
        || target.starts_with("../")
        || target.ends_with(".wasm")
        || path.is_file();
    if looks_like_file {
        target.to_owned()
    } else {
        format!("pkg://{target}")
    }
}
