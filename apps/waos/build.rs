//! Names the form factor once, as Tauri's build script does: `desktop` where WaOS's windows are
//! the system's own, `mobile` on a phone's systems, Android and iOS; and the target triple WaOS
//! is built for (`WAOS_TARGET`).

fn main() {
    println!("cargo::rustc-check-cfg=cfg(desktop)");
    println!("cargo::rustc-check-cfg=cfg(mobile)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let form_factor = if os == "android" || os == "ios" {
        "mobile"
    } else {
        "desktop"
    };
    println!("cargo::rustc-cfg={form_factor}");
    // The target WaOS is built for, whose native code settings it takes at start as the build
    // step that prebuilds its apps' code does (`waos_engine::native_code_execution`).
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo::rustc-env=WAOS_TARGET={target}");
}
