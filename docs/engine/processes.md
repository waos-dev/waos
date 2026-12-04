# Processes

- **Processes form a tree:** WaOS starts one when you open an app, and a process can start others, which end and freeze with it. ([running](/crates/waos-engine/src/running/mod.rs), [child.rs](/crates/waos-engine/src/running/child.rs), [runnable.rs](/crates/waos-engine/src/running/runnable.rs))
- **A process gets only what it's given:** its arguments, variables, folders and machines, and its parent's permissions only when given them. ([processes](/crates/waos-engine/src/processes/mod.rs), [instances.rs](/crates/waos-engine/src/running/instances.rs))
- **An app starts a command by name with `wasdk::process`**, `std::process`'s API with its calls awaited: a name is found along `PATH`, as `execvp` finds it, and the child gets only what the command adds or inherits. ([process.rs](/sdk/wasdk/src/process.rs))
- **Every process has `/dev/null` and a standard environment:** `HOME`, `USER`, `PATH=/bin`, and `TMPDIR` where it has a `/tmp`. ([devices.rs](/crates/waos-engine/src/files/devices.rs), [wasi](/crates/waos-engine/src/wasi/mod.rs))
- **A process acts for the app you opened:** what it does shows as that app's, and it never does more than that app may. ([running](/crates/waos-engine/src/running/mod.rs), [access](/crates/waos-engine/src/access/mod.rs))
- **An app and a tool are both processes;** a tool just shows in a terminal instead of a window. ([manifest.rs](/crates/waos-package/src/manifest.rs))
- *Today:* a process starts in `/` (wasi-libc before WebAssembly/wasi-libc#917 doesn't read the working folder it's given); terminals are refused. ([TODO](/TODO.md), [processes](/crates/waos-engine/src/processes/mod.rs))
