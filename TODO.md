# WaOS4 TODO & Roadmap

Tracked backlog of planned platform improvements and follow-ups.

## Platform Capabilities
- [ ] **Process inspection capability** (`process.list` / metrics): read-only kernel process tree & resource stats for tools like `htop` and a native WaOS Task Manager (without emulating Linux `/proc`).
- [ ] **`waos:packages/manage@0.1.0` WIT bridge**: expose `waos-cap-packages`'s `PackageManager` (`packages.manage`) to sandboxed guest CLIs so users can run `pkg install` / `pkg source add` directly inside a terminal shell.
- [ ] **HTTP host policy & system proxy**: optional per-host permission rules, system proxy detection, and DNS pinning in `waos-cap-http` (`HostHttp`).

## Mobile & Platform Polish
- [ ] **Android SAF & iOS file-handle persistence**: bridge `PickedFile::Handle` / `PickedFolder::Handle` (and Android persistable URI permissions) in `WaftFilePicker` / `MountTable`.
- [ ] **iOS JIT / AltStore signing**: enable Cranelift JIT on physical iOS devices alongside the existing Pulley fallback.
- [ ] **Windows & Linux GPU surface interop**: zero-copy hardware surface sharing in `apps/waos/src/os/{windows,linux}.rs`.
- [ ] **Window composition mode**: optional coherent/tabbed desktop window mode switching.

## App Ecosystem
- [x] **Port heavy GUI & multimedia apps**: Ruffle (Flash player: WebGPU + Audio + HTTP/Sockets + input + clipboard + fonts) ported and verified live on WaOS4.
- [ ] **Batch-port CLI / TUI tools**: expand `ports/` beyond reference ports (`ripgrep`, `jaq`) to `wget`/`xh`, `fd`, `bat`, `htop`, etc. using `docs/porting-apps.md` and `./ports/verify.sh`.
