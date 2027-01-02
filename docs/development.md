# Development rules and workflow

How work lands in this repository. These rules bind people and agents alike. Procedures live in
the repository's skills under [`.agents/skills/`](../.agents/skills); `AGENTS.md` tells agents
which one to load. Facts that can go stale carry the date they were recorded.

## Ground rules

- **Rust workspace, std first.** Cargo 1.99, edition 2024, virtual workspace at the root
  `Cargo.toml` with six crates under `crates/`. The dependency list under **Dependencies** is
  exhaustive; add nothing without an explicit ask. `cargo fmt` formatted, clippy clean under
  `-D warnings` — no `#[allow]` suppressions.
- **One gate.** `bash scripts/check_gate.sh` runs everything a change must pass, in the order that
  fails fastest: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`,
  then `bun test scripts/memory scripts/live`. It is the only definition of green; a change may not
  add to its failures.
- **Loop first.** Before reading, `bun run memread "<task>"`; plan freely, then before editing
  `bun run claim "<globs>" "<task>"` (waits up to five minutes for an overlapping claim, then
  exits 1 with `OVERLAP (same paths)`); on hand-back, `bun run release "<what landed>"`. Memory
  holds durable facts and their reasons, not work logs or secrets.
- **Ponytail.** Smallest complete change: reuse before adding; no unrequested dependency,
  abstraction or option; split by responsibility, not line count; mark shortcuts
  `shortcut: <limit>, <when to upgrade>`; review with `ponytail-review`; ledger deferred
  shortcuts with `ponytail-debt`.

## Workspace

Root `Cargo.toml` is a virtual workspace (no root package); all six crates are version `0.9.0`.
Binaries `sodium`, `sodium-gui` and `sodiumd` are built from `crates/sodium-cli`
(`src/main.rs`, `src/bin/sodium_gui.rs` and `src/bin/sodiumd.rs`). `sodium-gui` is the
Windows GUI-subsystem entry point for desktop launches; `sodium` stays console-subsystem for
CLI/TUI use.

|Crate|Owns|
|---|---|
|`crates/sodium-ghostty-sys`|Pinned libghostty-vt build and link (`build.rs` + Zig), generated checked-in bindings, safe terminal wrapper, Kitty PNG decode callback. The only crate that calls libghostty.|
|`crates/sodium-proto`|Std-only wire messages, cell/style/color types, length-prefixed frame codec, control actions and values.|
|`crates/sodium-core`|Config (plus Lua overrides/plugins), shell resolution, session names, PTY/ConPTY and process-group signals, session/tab/BSP state, status row, command dispatch, compositor, keymap, Kitty store, upload sink, headless control, coalescing server, session-host proxy and transports.|
|`crates/sodium-tui`|Host-terminal raw-mode client: ANSI renderer, input decoder, pane-clipped Kitty forwarding, terminal restore guard.|
|`crates/sodium-gui`|Native window chrome, Windows GDI renderer for the composed grid and RGBA images, selection/copy, drop and clipboard upload capture.|
|`crates/sodium-cli`|Bins `sodium`, `sodium-gui` and `sodiumd`: argument parsing, config-first startup, daemon auto-start and stale-socket recovery, SSH stdio bridge, client mode selection (terminal TUI default, `--tui`/`--gui`, in-GUI switch request), Windows no-console GUI entry point, headless `session`/`tab`/`pane` control and plain output.|

`sodium-proto` stays std-only so every client and the daemon share one codec. `sodium-core` never
imports a GUI toolkit, and only `sodium-ghostty-sys` calls libghostty.

## Toolchain and commands

- **Rust:** `cargo` / `rustc` 1.99, edition 2024. Common workspace commands from the repository
  root:
  - `cargo build` / `cargo build --release` (release binaries in `target/release/sodium`,
    `target/release/sodium-gui` and `target/release/sodiumd`, `.exe` on Windows)
  - `cargo test --workspace` (or `cargo test -p sodium-core` for one crate)
  - `cargo clippy --all-targets -- -D warnings`
  - `cargo fmt --check` (apply with `cargo fmt`)
  - `cargo build -p sodium-ghostty-sys` to build only the pinned C library
- **Pinned Zig and libghostty build:** libghostty is mandatory, pinned and built from the vendored
  Ghostty submodule at `crates/sodium-ghostty-sys/vendor/ghostty`. Initialize it once with
  `git submodule update --init --recursive`. `crates/sodium-ghostty-sys/LIBGHOSTTY_PIN` records
  `zig_version=0.17.0`, `ghostty_tag=v1.4.0`, `ghostty_commit=83fb95624b0439ee660c2679b43b38c8b63769cd`
  and `library=libghostty-vt`. `build.rs` verifies the vendored commit (when the checkout has
  `.git`), requires Zig to report exactly the pinned version, runs
  `zig build -Demit-lib-vt=true -Doptimize=ReleaseFast` inside the vendored source, and links the
  resulting static library (`ghostty-vt-static.lib` on Windows, `libghostty-vt.a` on Unix). Zig
  is taken from the
  `ZIG` environment variable, else `zig` on `PATH`; a missing submodule, wrong version or failed
  build blocks the workspace build with no fallback.
  `ZIG=C:/Users/riski/toolchains/zig-x86_64-windows-0.17.0/zig.exe cargo build` is the local
  Windows form when Zig is not on `PATH`.
- **Bindings:** `crates/sodium-ghostty-sys/src/bindings.rs` is generated from the pinned
  libghostty header (bindgen header comment: `rust-bindgen 0.73.2`) and checked in. Upgrade the pin
  and regenerate the bindings in one deliberate commit; never hand-edit the ABI.
- **Bun scripts:** `bun` 1.4 with `package.json` scripts drives memory and live claims plus
  `bun run build`, which builds the release binaries and Windows artifacts under `dist/`:
  `sodium-<version>-windows-x86_64-setup.exe` (Inno Setup 6, `windows/sodium.iss`) and
  `sodium-<version>-windows-x86_64-portable.zip`. Build prerequisites are Bun 1.4, Windows SDK
  `rc.exe` (found from the Windows SDK or `RC`), Inno Setup 6 (`winget install -e --id JRSoftware.InnoSetup`)
  and the Windows built-in `tar.exe`; users do not need them. Do not add npm dependencies. Run
  `bash scripts/check_gate.sh` from Git Bash; bun needs `C:/...` paths or `cd` into the repo first.
- **Agent memory** (`scripts/memory/mem.ts`): `bun run memwrite`, `memread`, `memedit`,
  `memdelete`. Configuration is `MEMORY_EMBED_*` in `.env`; without `MEMORY_EMBED_MODEL` every
  command refuses rather than pretending the store is empty. Vectors live beside the text in
  `memory/<stamp>-<sha6>.json`, so a clone searches offline.
- **Parallel sessions** (`scripts/live/live.ts`): `claim`, `live`, `release` and `release --id
  <session>`; state lives in the untracked `.agents/live/`. Claims stick until released, a claim
  whose owning harness process on this host is gone is pruned automatically, and an overlapping
  `claim` waits `LIVE_WAIT_SEC` (300s) before exiting 1. `LIVE_TTL_MIN > 0` restores an idle expiry.

## Dependencies

The root `[workspace.dependencies]` table and per-crate manifests are the complete list:

- `tokio` — async IPC, PTY/process IO, signals and timers (`sodium-core`, `sodium-tui`,
  `sodium-gui`, `sodium-cli`), with per-crate feature subsets.
- `toml`, `sha2` and `mlua` (`lua54`, `vendored`, `send`) — hand-validated config parsing,
  SHA-256 upload integrity, and embedded Lua config overrides/plugin commands and status widgets in
  `sodium-core`.
- `png` — libghostty's `GHOSTTY_SYS_OPT_DECODE_PNG` callback in `sodium-ghostty-sys` and
  clipboard bitmap encoding in `sodium-gui`.
- `portable-pty` — Unix PTY and Windows ConPTY creation/resize/child handling in `sodium-core`.
- `nix` — Unix-only (`signal`, `process`, `user`) process-group signalling in `sodium-core`.
- `windows` — Windows-only Win32 window, GDI, keyboard, clipboard, drop and shell APIs in
  `sodium-gui`.
- `gtk4` — declared in `[workspace.dependencies]` for the later Linux native client; no v0.1
  crate links it.
- `libghostty-vt` — not a crates.io dependency; built from the pinned vendored Ghostty source as
  above.

No `serde`, `clap`, `libc`, `wgpu`, image crate, runtime FFI loader or alternate terminal engine
is present or allowed without an explicit request. Prefer std and small cfg-gated OS declarations
(CLI parsing, key parsing, base64 for Kitty APC, TUI raw/alternate-screen mode switching). Mark
known limits with `shortcut: <limit>, <when to upgrade>`.

## Tests

- `cargo test` runs the workspace unit tests in each crate's `#[cfg(test)]` modules plus the CLI
  end-to-end lifecycle tests in `crates/sodium-cli/tests/lifecycle.rs` against the real `sodium`
  and `sodiumd` binaries. Coverage includes the protocol codec, config validation, keymap,
  shell resolution, BSP layout/compositor, Kitty store and clipping, upload sanitization/caps,
  headless control and tmux-like command dispatch, config Lua overrides/plugins, status row
  templates/git widgets, server lifecycle on temp sockets/named pipes, the stdio bridge without a
  real SSH host, TUI input/rendering/prompt, GUI selection/upload/dim helpers, and CLI
  argument/output/exit codes.
- Loop tests: `bun test scripts/memory scripts/live`.
- Keep tests deterministic and isolated (temp directories, unique sockets/pipes, no real network);
  new tests only on request or for edge cases. Each test runs in seconds and the gate stays fast.
- Run `bash scripts/check_gate.sh` after the last edit; never yield a code change unverified.

## CI

`.github/workflows/ci.yml` runs on push and pull request with a `windows-latest` and
`ubuntu-latest` matrix:

1. Checks out the repo with `submodules: recursive` so the pinned Ghostty source is present.
2. Installs Rust `1.99` with `rustfmt` and `clippy`.
3. Normalizes CRLF in `scripts/*.sh` and `crates/sodium-ghostty-sys/LIBGHOSTTY_PIN`, reads
   `zig_version` from the pin and installs it with `mlugg/setup-zig@v1`.
4. Installs bun (`oven-sh/setup-bun@v2`).
5. Builds the pinned library with `cargo build -p sodium-ghostty-sys`.
6. Runs `bash scripts/check_gate.sh`.

The Windows job exercises the native GUI code; the Linux job builds the workspace without a native
GUI backend (attach falls back to TUI). When the Linux GTK4 and macOS AppKit clients land, their
jobs add the GTK4 dev packages and a macOS matrix entry respectively; macOS has no v0.1 CI job.

## Workflow

1. **Small change:** edit, run the gate, commit, update skill/docs/memory if the change made one stale.
2. **Feature over three files or one session:** `specs` skill — write
   `specs/<slug>/{requirements,design,tasks}.md` until
   `python .agents/skills/specs/references/spec-check.py specs/<slug>` prints `ok`, then hand the
   tasks to the `worktree` skill, which runs one subagent per lane in its own worktree, reviews
   every `Verify:`, merges in the printed order and runs the gate on the merged tree.
3. **After every merge:** tick `tasks.md`, append the execution log with SHAs and real numbers,
   fix stale docs in the same commit, and write a memory only for a fact no file states.

Migrations and schema changes — none; the session host keeps session state in memory only, no
persisted data or formats exist. The frontend copies the current `sodiumd` executable to a
content-addressed per-user runtime cache (`%TEMP%\sodium-hosts\<hash>\sodium-host.exe` on Windows,
`$XDG_RUNTIME_DIR/sodium/hosts` or `/tmp/sodium-<uid>/hosts` on Unix) so an update can replace
installed binaries while the host runs; that is a binary cache, not session state. If a persistent
format lands, record version/upgrade rules here before the first shipped data.

Versioning — semver per crate in each crate's `Cargo.toml`, identical across all six crates
(currently `0.9.0`; regenerate `Cargo.lock` when it changes). Bump in the same change: minor for
new features, patch for fixes, bug fixes, refactors and compatibility additions. Major is never
bumped by agents — only a human changes it. A feature change bumps minor only; docs, tests and
loop-tooling-only changes do not bump.

## Verification

- Run `bash scripts/check_gate.sh` after the last edit; never yield a code change unverified.
- A change that keeps behaviour needs the project's static check. A behaviour change needs the
  tests of the changed code and its callers. Every edge case the request names must be run.
- UI changes: verify the actual surface in a browser or terminal, in both themes/locales where the
  product has them.
- New tests only on request or for edge cases; keep them deterministic and isolated.
- Delete throwaway scripts after the smoke proof. Docs/changelog only when user-visible behaviour
  changed, in the repository's own wording.
