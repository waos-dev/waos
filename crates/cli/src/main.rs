mod args;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waos_bridge_wasi_cli::{CliBridge, HostStderr, HostStdout, OutputSink, with_stdio};
use waos_bridge_wasi_clocks::{ClocksBridge, with_clocks};
use waos_bridge_wasi_fs::{FilesystemBridge, mount as mount_dir};
use waos_bridge_wasi_random::{RandomBridge, with_random};
use waos_cap_clocks::HostClock;
use waos_cap_files::{DirCap, HostDirectory};
use waos_cap_random::HostRandom;
use waos_kernel::{ExitStatus, Kernel, ProcessEnv, RevokeGate};
use waos_runner_wasm::{Program, Runner};

use args::{Command, RunConfig};

#[tokio::main]
async fn main() -> ExitCode {
    match args::parse() {
        Ok(Command::Help) => {
            args::print_usage();
            ExitCode::SUCCESS
        }
        Ok(Command::Run(config)) => execute_or_report(config).await,
        Err(msg) => {
            eprintln!("error: {msg}");
            args::print_usage();
            ExitCode::from(2)
        }
    }
}

async fn execute_or_report(config: RunConfig) -> ExitCode {
    match run_component(config).await {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

async fn run_component(config: RunConfig) -> Result<ExitCode, String> {
    let kernel = Kernel::new(tokio::runtime::Handle::current());
    let runner = build_runner()?;
    let program = load_program(&runner, &config.wasm_path)?;

    let name = derive_process_name(&config.wasm_path);
    let gate = RevokeGate::new();
    let env = build_process_env(&name, &config, &gate)?;

    if config.verbose {
        print_launch_summary(&name, &config);
    }

    let job = kernel
        .root_job()
        .create_child()
        .map_err(|e| format!("failed to create job: {e}"))?;
    let process = job
        .create_process(&name, env)
        .map_err(|e| format!("failed to create process: {e}"))?;
    runner
        .start(&process, &program)
        .map_err(|e| format!("failed to start `{name}`: {e}"))?;

    if let Some(ms) = config.revoke_after_ms {
        schedule_revocation(gate, ms, config.verbose);
    }

    let status = process.wait().await;
    Ok(map_exit_status(&name, status, config.verbose))
}

fn build_runner() -> Result<Runner, String> {
    Runner::builder()
        .interface(FilesystemBridge)
        .interface(CliBridge)
        .interface(ClocksBridge)
        .interface(RandomBridge)
        .build()
        .map_err(|e| format!("failed to initialize Wasm runner: {e:#}"))
}

fn load_program(runner: &Runner, path: &Path) -> Result<Program, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    runner
        .compile(&bytes)
        .map_err(|e| format!("failed to compile component: {e}"))
}

fn build_process_env(
    name: &str,
    config: &RunConfig,
    gate: &RevokeGate,
) -> Result<ProcessEnv, String> {
    let stdout: Arc<dyn OutputSink> = Arc::new(HostStdout);
    let stderr: Arc<dyn OutputSink> = Arc::new(HostStderr);
    let clock = Arc::new(HostClock::new());
    let random = Arc::new(HostRandom);

    let env = with_stdio(ProcessEnv::new(), stdout, stderr);
    let env = with_clocks(env, clock.clone(), clock);
    let mut env = with_random(env, random).arg(name);

    for mount in &config.mounts {
        let dir = HostDirectory::open(&mount.host_path)
            .map_err(|e| format!("failed to open mount {}: {e}", mount.host_path.display()))?;
        let cap = DirCap::new(Arc::new(dir), mount.rights, gate.child().token());
        env = mount_dir(env, &mount.guest_path, cap)?;
    }
    for (k, v) in &config.env_vars {
        env = env.env_var(k, v);
    }
    for arg in &config.guest_args {
        env = env.arg(arg);
    }
    Ok(env)
}

fn derive_process_name(wasm_path: &Path) -> String {
    wasm_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .to_owned()
}

fn print_launch_summary(name: &str, config: &RunConfig) {
    eprintln!("[waos] launching `{name}` ({})", config.wasm_path.display());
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
