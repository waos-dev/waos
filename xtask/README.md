# xtask

`cargo xtask <task>`: the repository's own chores.

- **Takes**: `wit/`, read with `wit-parser` as wasmtime's `bindgen!` reads it; rustfmt, from the toolchain; a release's `.ipa`, its Info.plist and its executable's code signature.
- **Provides**: `sync-wit`, which copies `wit/` into each crate that generates bindings from it and generates the WIT's value types as plain Rust (`crates/waos-capabilities/src/wit.rs`) with the engine's conversions to its own (`crates/waos-engine/src/wit_conversions.rs`); `check-wit-versions`, which fails when a WIT package changed under the same version; `altstore-source`, which writes WaOS's AltStore source for a release from its `.ipa`.
- **Used by**: whoever changes `wit/`, and CI, which checks both; the release workflow, which writes the AltStore source.
