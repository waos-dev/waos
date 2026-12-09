mod args;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waos_bridge_wasi_cli::{HostStderr, HostStdout, OutputSink, STDERR_SERVICE, STDOUT_SERVICE};
use waos_files::HostDirectory;
use waos_kernel::ExitStatus;
use waos_runner_wasm::Program;
use waos_runtime::{AppInstance, AppSpec, Runtime};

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
    let runtime = Runtime::new(tokio::runtime::Handle::current())
        .map_err(|e| format!("failed to initialize WaOS runtime: {e:#}"))?;
    let program = load_program(&runtime, &config.wasm_path)?;
    let spec = build_app_spec(&config)?;
    let app_name = spec.name.clone();

    if config.verbose {
        print_launch_summary(&app_name, &config);
    }

    let instance = Arc::new(
        runtime
            .launch(&program, spec)
            .map_err(|e| format!("failed to launch `{app_name}`: {e}"))?,
    );

    if let Some(ms) = config.revoke_after_ms {
        schedule_revocation(instance.clone(), ms, config.verbose);
    }

    let status = instance.wait().await;
    Ok(map_exit_status(&app_name, status, config.verbose))
}

fn load_program(runtime: &Runtime, path: &Path) -> Result<Program, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    runtime
        .compile(&bytes)
        .map_err(|e| format!("failed to compile component: {e}"))
}

fn build_app_spec(config: &RunConfig) -> Result<AppSpec, String> {
    let app_name = derive_app_name(&config.wasm_path);
    let stdout: Arc<dyn OutputSink> = Arc::new(HostStdout);
    let stderr: Arc<dyn OutputSink> = Arc::new(HostStderr);

    let mut spec = AppSpec::new(&app_name)
        .service(STDOUT_SERVICE, stdout)
        .service(STDERR_SERVICE, stderr)
        .arg(app_name);

    for mount in &config.mounts {
        let dir = HostDirectory::open(&mount.host_path)
            .map_err(|e| format!("failed to open mount {}: {e}", mount.host_path.display()))?;
        spec = spec.mount(mount.guest_path.clone(), Arc::new(dir), mount.rights);
    }
    for (k, v) in &config.env_vars {
        spec = spec.env_var(k.clone(), v.clone());
    }
    for arg in &config.guest_args {
        spec = spec.arg(arg.clone());
    }
    Ok(spec)
}

fn derive_app_name(wasm_path: &Path) -> String {
    wasm_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .to_owned()
}

fn print_launch_summary(app_name: &str, config: &RunConfig) {
    eprintln!(
        "[waos] launching `{app_name}` ({})",
        config.wasm_path.display()
    );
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

fn schedule_revocation(instance: Arc<AppInstance>, delay_ms: u64, verbose: bool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if verbose {
            eprintln!("[waos] revoking all capabilities after {delay_ms}ms");
        }
        instance.revoke_all();
    });
}

fn map_exit_status(app_name: &str, status: ExitStatus, verbose: bool) -> ExitCode {
    match status {
        ExitStatus::Exited(code) => {
            if verbose {
                eprintln!("[waos] `{app_name}` exited with code {code}");
            }
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        ExitStatus::Killed => {
            eprintln!("[waos] `{app_name}` was killed");
            ExitCode::from(137)
        }
        ExitStatus::Crashed(reason) => {
            eprintln!("[waos] `{app_name}` crashed: {reason}");
            ExitCode::FAILURE
        }
    }
}
