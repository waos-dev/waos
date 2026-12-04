# WaOS

WaOS runs apps: WebAssembly components that draw with WebGPU. `crates/waos-engine` is the engine any app can embed, `crates/waos` the whole, `apps/waos` the WaOS app, `wit/` the interface apps are built against, `sdk/wasdk` what they are written with. How it works: [docs/waos.md](docs/waos.md).

The code calls an app a "program", the older word; rename it to "app" in what a change touches anyway.

## Commands

```bash
cargo build                                        # what runs on this machine; no app
cargo waft run -p waos-app                         # the WaOS app, built with the loader and window library its apps' windows run in
cargo test --workspace
cargo clippy --workspace --all-targets
cargo build -p <app> --target wasm32-wasip3        # an app, as a component
wasm-tools component wit wit/                      # checks the WIT package
cargo xtask sync-wit                               # after editing wit/
```

## Rules

- **Code follows the design, never a patch.** Before writing code, answer what it must do (its essential complexity), how that is said well in code, who owns the logic, and whether the architecture holds it as it is; if it doesn't, stop and improve the architecture first. `inherit-grants` was added for one need and missed the app's own folders; Fuchsia's one copy flag per kind of thing answered all of it at once. `~/.claude/skills/essential-first/SKILL.md` says it at length.
- **Changes to this file go to the lead first.** It steers every agent.
- **Before changing `wit/`, read [the interface's rules](docs/engine/interface.md).**
- **The lead settles the WIT before it is written.** It is what every app is built against.
- **`unsafe` only where a system API is wrapped**, so unsafe code stays in a few known places; a crate that needs it denies the lint rather than forbidding it.
- **Names are the words anyone would use for the thing:** plain nouns for values (`request_id`, `granted_folder`), plain verbs for actions. Never a shorthand that reads only once you know the code: a verb or a loose word made into a type or field (`Pick`, `needs`, `gone_on`, `NotKept`), a phrase made into an identifier (`time_to_finish`), a made-up role (`Keeper`), a verb that says nothing (`tell`).
- **A concept takes the term the systems or a major project already use** (`grace period`, `freeze`, `inhibitor`, `policy`), meaning here what it means there, and one word for it everywhere. A design starts with its terms and where each comes from.
- **Every resource has one owner, which keeps its rules, so no caller can forget one; dependencies go one way.** A domain service depends on its own store, never on another service; a rule that spans domains lives in `WaOS`, the use cases above them. Installing an app stops the version that runs: `WaOS`'s install does it, not the package manager, and not the library that asks. An owner is handed what it needs (a store, a compiler) when it is made. [docs/domains.md](docs/domains.md) is the map.
- **No `RefCell` unless the problem needs it.** Shared mutable state hides who changes what.
- **An API agents use explains itself.** When an agent has to read the source to use one, its docs or its shape is the bug.
- **Waft comes from crates.io.** To build against an unreleased Waft, a branch adds `[patch.crates-io]` until Waft releases.
- **Work goes on a branch and a pull request**, here and in Waft and Valo; never on `main`. The lead merges.
- **Time matters.** Run only the checks a change needs; raise a slow check or a long wait with the lead.
- **Tests follow Clean Code's F.I.R.S.T.,** one concept each.
- **No test passes by a patch** (a sleep, a retry, a longer timeout, a fake of our own code). Use the tests' shared helpers; raise what they lack with the lead.

## References

Established systems WaOS takes its designs from, read in shallow clones under `.reference/` (ignored by git), cloned only as far as the question needs:

- **Fuchsia, first, for the OS's structure**: handles, a namespace per process, components, packages, runners. Take its parts and owners; take what the user sees from Android and iOS. `git clone --depth 1 --filter=blob:none --sparse https://fuchsia.googlesource.com/fuchsia .reference/fuchsia`, then `git -C .reference/fuchsia sparse-checkout set docs sdk/fidl` and the parts needed. Starting a command took `fdio_spawn`'s one copy flag per kind of thing as `command`'s `inherit-*` calls, rather than an invented "inherit all".
- **Android and iOS** for what the user sees and how apps live: questions, settings, tasks, the store, freezing (their docs).
- **Chromium, Firefox and Dawn** for what a browser already solved: GPU, media, sandboxing, permissions.

## Docs

- **A doc line says what someone can count on, not how it is built today.**
- `docs/` says how WaOS works, by topic from [docs/waos.md](docs/waos.md) down: each rule one line, saying first what someone sees, a *Why:* where the reason isn't obvious, a *Today:* where the code differs from the intent, and a link to the code that keeps it. Docs change in the same commit as the code they describe.
- [docs/domains.md](docs/domains.md) says what each part is for and what it offers; a change to a part's public calls changes its section in the same commit.
- **A change to `docs/` or to the website goes to the lead for review before it's made.**
- A crate's README says in a sentence or two what the crate is for. Plans go in `TODO.md`.
- Module docs say what the module is for and the invariant an editor could break; comments say only what the code can't.
