# WaOS

WaOS runs apps: WebAssembly components that draw with the GPU through wgpu, each in a sandbox with only what its user allows, using the system's own windows, menus and dialogs. One build runs on every platform WaOS runs on.

- **[Apps](apps/)**: what an app is and how it reaches a user. [Packages](apps/packages.md), [sources](apps/sources.md).
- **[Engine](engine/)**: runs apps and serves them the interface. [Interface](engine/interface.md), [lifecycle](engine/lifecycle.md), [threads](engine/threads.md), [windows](engine/windows.md), [what the user controls](engine/control.md), [files](engine/files.md), [processes](engine/processes.md), [machines](engine/machines.md), [network](engine/network.md), [media](engine/media.md), [system](engine/system.md).
- **[WaOS](/crates/waos/src/lib.rs)**: the whole, starting the services and the engine in order and owning what runs.
- **[Shell](shell/)**: the WaOS app, showing apps on each platform. [Desktop](shell/desktop.md), [phone](shell/phone.md), [library](shell/library.md).
- **[The parts, and who owns what](domains.md)**: what each part is for and what it offers, and the one thing each owns.
- **[Tools](tools/)**: building, driving and testing apps. [Dev tools](tools/dev-tools.md), [tests](tools/tests.md).
