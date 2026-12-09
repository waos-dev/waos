//! Compiles guest WASI 0.3 example components for `wasm32-unknown-unknown` and encodes them
//! with `wit-component` so `cargo test` always exercises real, up-to-date `.wasm` components.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "wasm32-unknown-unknown";

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let demo_dir = manifest_dir.join("../../examples/demo-guest");

    println!("cargo:rerun-if-changed={}", demo_dir.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        demo_dir.join("Cargo.toml").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("../../bridges").display()
    );

    let target_dir = out_dir.join("target");
    build_guest(&demo_dir, &target_dir);

    let core_wasm = target_dir
        .join(TARGET)
        .join("release")
        .join("demo_guest.wasm");
    let component_wasm = out_dir.join("demo-guest.wasm");
    encode_component(&core_wasm, &component_wasm);

    let generated = format!(
        "pub const DEMO_GUEST: &str = {:?};\n",
        component_wasm.display().to_string()
    );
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
    assert!(status.success(), "building demo-guest failed");
}

fn encode_component(module_path: &Path, output_path: &Path) {
    let module = fs::read(module_path).unwrap();
    let encoded = wit_component::ComponentEncoder::default()
        .module(&module)
        .and_then(|encoder| encoder.validate(true).encode())
        .unwrap_or_else(|e| panic!("encoding component failed: {e:#}"));
    fs::write(output_path, encoded).unwrap();
}
