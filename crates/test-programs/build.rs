//! Compiles guest WASI 0.3 example components for `wasm32-unknown-unknown` and encodes them
//! with `wit-component` so `cargo test` always exercises real, up-to-date `.wasm` components.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "wasm32-unknown-unknown";
const GUESTS: [(&str, &str, &str); 6] = [
    ("DEMO_GUEST", "guest-demo", "guest_demo.wasm"),
    ("SPAWNER_GUEST", "guest-spawner", "guest_spawner.wasm"),
    (
        "PIPE_PARENT_GUEST",
        "guest-pipe-parent",
        "guest_pipe_parent.wasm",
    ),
    (
        "PERMISSIONS_GUEST",
        "guest-permissions",
        "guest_permissions.wasm",
    ),
    ("COREUTILS_GUEST", "guest-coreutils", "guest_coreutils.wasm"),
    ("SH_GUEST", "guest-sh", "guest_sh.wasm"),
];

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target_dir = out_dir.join("target");

    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("../../bridges").display()
    );

    let mut generated = String::new();
    for (const_name, dir_name, wasm_name) in GUESTS {
        let guest_dir = manifest_dir.join("../../examples").join(dir_name);
        println!("cargo:rerun-if-changed={}", guest_dir.join("src").display());
        println!(
            "cargo:rerun-if-changed={}",
            guest_dir.join("Cargo.toml").display()
        );

        build_guest(&guest_dir, &target_dir);
        let core_wasm = target_dir.join(TARGET).join("release").join(wasm_name);
        let component_wasm = out_dir.join(format!("{dir_name}.wasm"));
        encode_component(&core_wasm, &component_wasm);

        writeln!(
            generated,
            "pub const {const_name}: &str = {:?};",
            component_wasm.display().to_string()
        )
        .unwrap();
    }

    fs::write(out_dir.join("programs.rs"), generated).unwrap();
}

fn build_guest(guest_dir: &Path, target_dir: &Path) {
    let status = Command::new(env::var_os("CARGO").unwrap())
        .args(["build", "--release", "--target", TARGET, "--manifest-path"])
        .arg(guest_dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target_dir)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .status()
        .expect("failed to invoke cargo for guest build");
    assert!(status.success(), "building {} failed", guest_dir.display());
}

fn encode_component(module_path: &Path, output_path: &Path) {
    let module = fs::read(module_path).unwrap();
    let encoded = wit_component::ComponentEncoder::default()
        .module(&module)
        .and_then(|encoder| encoder.validate(true).encode())
        .unwrap_or_else(|e| panic!("encoding component failed: {e:#}"));
    fs::write(output_path, encoded).unwrap();
}
