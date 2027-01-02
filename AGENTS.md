# sodium — Code Style and Standards

This repository runs a closed loop: memory before reading, claims before editing, skills for
procedures, specs for features, worktree lanes for parallel work, docs for rules and rationale.
Every change leaves the loop truer than it found it.

## Memory: Look It Up Before You Read Anything

Memory is consulted on essentially every run: before the first file read, run
`bun run memread "<what you are about to do>"`. One offline command over JSON in `memory/`, so
looking is never expensive enough to skip, and a hit is a constraint until the source contradicts
it. Record a durable fact the moment you learn it with `bun run memwrite "<fact, with the reason>"`,
correct a wrong memory with `bun run memedit` instead of adding a second, and name it in the turn's
receipt. The `memory` skill has the shape and the pitfalls.

## Parallel Sessions Share This Directory

Another agent may be editing this checkout while you work: one `git` index, one working tree, so
their writes land inside your diff. A change you did not author is never "not mine, ignored".

1. `memread` first. Read and plan freely — another session's claim only stops writes. Before you
   edit, `bun run claim "<globs>" "the task"` — e.g. `bun run claim "src/*.rs, migrations/" "the task"`.
   An overlapping claim waits up to 5 minutes for the holder to `release`, then registers and
   returns; if the command backgrounds, keep reading and `wait` before editing. If it times out it
   exits 1 with `OVERLAP (same paths)`: do not edit those files, name the holding session and
   stop. `ADJACENT (same folder)` means read their claim and note, then continue.
2. `bun run release "<one line: what landed>"` when you hand back, so the next session reads it.
   Claims stick until released (no idle expiry); a claim whose owning harness process on this host
   is gone is pruned automatically, and `bun run release --id <session> "<reason>"` clears a dead
   claim from a harness that exported no owner pid.
3. When a file moved under you, `bun run live` and name the session that claims it — never
   silently adopt, revert or ignore someone else's change.

Claims are local and untracked (`.agents/live/`), so they never become a commit or a conflict.

## Skill Index

Read the matching `.agents/skills/<name>/SKILL.md` before acting in its area.

|Skill|Path|Trigger / Purpose|
|---|---|---|
|`memory`|`.agents/skills/memory/SKILL.md`|writing or reading agent memory (`memread`/`memwrite`), deciding memory vs skill vs AGENTS.md|
|`skill-manager`|`.agents/skills/skill-manager/SKILL.md`|creating, patching, compacting, retiring a skill; keeping this index true|
|`specs`|`.agents/skills/specs/SKILL.md`|a feature request that needs a spec: `specs/<slug>/` requirements, design, tasks|
|`worktree`|`.agents/skills/worktree/SKILL.md`|running a spec's tasks in parallel git-worktree lanes|
|`ponytail`|`.agents/skills/ponytail/SKILL.md`|the smallest complete change on any coding task; levels lite/full/ultra|
|`ponytail-review`|`.agents/skills/ponytail-review/SKILL.md`|review a change: bugs, security, load, tests, speed, lean|
|`ponytail-audit`|`.agents/skills/ponytail-audit/SKILL.md`|audit the whole repo, ranked, one-shot|
|`ponytail-debt`|`.agents/skills/ponytail-debt/SKILL.md`|harvest `shortcut:` comments into a debt ledger|

Project skills go in the same table, one row each, path resolving to a real directory.

## Autonomous Learning & Skill Loop

1. **Recall First**: before any multi-step task, debugging session or domain workflow, run
   `bun run memread "<the task>"`, then check the Skill Index above and read the matching skill.
2. **Crystallize New Workflows**: after a task that took more than 3 tool calls, a non-obvious error
   or an undocumented workflow, create `.agents/skills/<topic>/SKILL.md` from the `skill-manager`
   template and add it to `## Skill Index`.
3. **Patch Stale Skills**: when a skill's command, flag or edge case is wrong, patch that `SKILL.md`
   with the working fix once resolved — the code wins over the skill, and a file near the ceiling is
   not exempt.
4. **Codify Corrections into `AGENTS.md`**: when the user corrects code, tooling or architecture —
   or you find an invariant — merge the rule into this file.
5. **Bounded Memory Hygiene**: never append chronological logs or duplicate rules; consolidate in
   place, offload playbooks into skills, record durable facts with `bun run memwrite`.
6. **Skill Size Ceiling**: **4,500 characters** per `SKILL.md` is a ceiling, never a target;
   `description` under 1,024. Measure with `LC_ALL=C.UTF-8 wc -m` after every edit. Offload depth to
   `references/<topic>.md`.

## Development Docs: Rules, Operations, Rationale

- `docs/development.md` — rules: toolchain, verification gate, versioning, migrations, git workflow.
  Read before the first commit.
- `docs/operations.md` — install, deploy, rollback, backups, destructive commands, smoke tests.
  Read before anything that deletes files or touches production.
- `docs/design-notes.md` — why shipped features are the way they are.

**Precedence when a page and the tree disagree** — the tree wins, and the page is fixed in the same
commit. Order: the code, then this file, then `docs/`, then `.agents/skills/`, then memory. Specs
under `specs/` are contracts while they execute; memory is recalled by similarity and supplements
the pages, never replaces one.

## Workspace Crate Map

Root `Cargo.toml` is a virtual workspace with six member crates under `crates/`, all at the same
version (currently `0.11.0`). Binaries `sodium`, `sodium-gui` (Windows GUI-subsystem desktop entry)
and `sodiumd` live in `crates/sodium-cli`.

|Crate|Owns|
|---|---|
|`crates/sodium-ghostty-sys`|Pinned libghostty-vt source build and link (`build.rs` + Zig), generated checked-in bindings, safe terminal wrapper, Kitty PNG decode callback. No workspace dependency; the only crate that calls libghostty.|
|`crates/sodium-proto`|Std-only wire messages, cell/style/color types, length-prefixed frame codec, control actions and values.|
|`crates/sodium-core`|Config load/validation (including Lua overrides/plugins via `lua.rs`), shell resolution, session names, PTY/ConPTY with process-group signals, session/tab/BSP state, status row (`status.rs`), tmux-like command dispatch (`command.rs`), compositor, keymap, Kitty image store, upload sink, headless control, coalescing server and transports.|
|`crates/sodium-tui`|Host-terminal raw-mode client: ANSI renderer, input decoder, pane-clipped Kitty forwarding, terminal restore guard.|
|`crates/sodium-gui`|Native window chrome and clients: Windows GDI renderer and Linux GTK4 backend for the composed grid and RGBA images, drag selection and copy, drop/clipboard upload capture.|
|`crates/sodium-cli`|Bins `sodium`, `sodium-gui` and `sodiumd`: argument parsing, config-first startup, daemon auto-start and stale-socket recovery, SSH stdio bridge, GUI-then-TUI selection, no-console Windows desktop entry, headless `session`/`tab`/`pane` control and plain output.|

## Dependencies

The dependency list is exhaustive; adding a crate needs an explicit ask. Std comes first.

- `tokio` — async IPC, PTY/process IO, signals and timers in `sodium-core`, `sodium-tui`,
  `sodium-gui` and `sodium-cli`.
- `toml`, `sha2` and `mlua` (`lua54`, `vendored`, `send`) — hand-validated config parsing,
  SHA-256 upload integrity, and local Lua config overrides/plugin commands and status widgets in
  `sodium-core`. Lua is embedded from the vendored source; no system Lua is required.
- `png` — libghostty's Kitty PNG decode callback in `sodium-ghostty-sys` and clipboard bitmap
  encoding in `sodium-gui`.
- `portable-pty` — Unix PTY and Windows ConPTY creation/resize/child handling in `sodium-core`.
- `nix` — Unix-only process-group signalling for pane and session close in `sodium-core`.
- `windows` — Windows-only Win32 window, GDI rendering, keyboard, clipboard, drop and shell APIs
  in `sodium-gui`.
- `gtk4` (feature `v4_10`) — Linux-only native client window, input, Pango cell rendering and
  Kitty texture compositing in `sodium-gui` (`target_os = "linux"`); needs GTK 4.10+ development
  packages (`libgtk-4-dev` on Debian/Ubuntu, `gtk4-devel` on Fedora).
- Pinned build inputs: Ghostty `v1.4.0` at commit `83fb95624b0439ee660c2679b43b38c8b63769cd`
  vendored as a git submodule at `crates/sodium-ghostty-sys/vendor/ghostty`, built as
  `libghostty-vt` with Zig `0.17.0`. Repo, tag, commit, Zig version and library name live in
  `crates/sodium-ghostty-sys/LIBGHOSTTY_PIN`; generated bindings are checked in at
  `crates/sodium-ghostty-sys/src/bindings.rs`.

## Milestones

- **v0.1 (shipped scope):** `sodiumd`, pinned libghostty-vt engine, tabs with BSP panes,
  cell-rendered tab bar, TUI client with pane-clipped Kitty forwarding, headless
  `session`/`tab`/`pane` CLI control, SSH bridge, and a minimal Windows native client (Win32
  standard title bar, GDI grid rendering, native Kitty compositing, selection/copy, drop/paste
  uploads). The workspace builds and tests on Linux; its native client is not part of v0.1.
- **Linux GTK4 client (shipped 0.11.0):** plain GTK4 window (no libadwaita), custom snapshot
  widget with Pango cell rendering and GDK memory textures for Kitty images, GTK event
  controllers for input/drops, XDG clipboard, same `chrome.*` rules; building needs GTK 4.10+
  development packages.
- **Later milestones:** macOS native client (AppKit `NSWindow` bridge via `swiftc`, no SwiftUI
  custom chrome) with the same kitty-like plain-window rule. TUI, daemon, CLI and protocol do not
  depend on the native GUI backends.

## Product Stance — Simple but Capable, Not Agentic

`sodium` is deliberately simple in surface and capable in what a terminal user needs: tabs, panes,
a single cell-rendered status/tab row, config, Kitty graphics, remote upload, a tmux-like command
prompt and optional local Lua config/plugins. Keep the interface and codebase small; every feature
must justify its screen space and complexity against a concrete terminal-user need.

- **Never call it agentic.** `sodium` is not an "agentic terminal multiplexer". Do not describe
  it that way in docs, strings or comments, and do not add AI agents, agent orchestration,
  prompt/chat panes, workflow dashboards, plugin marketplaces or cloud accounts. Local Lua
  plugins are user scripts in the config directory, not an app platform.
- **Capable also means headless CLI control.** Sessions, panes and the processes inside them are
  drivable from `sodium session ...`, `sodium tab ...`, `sodium pane ...` and
  `sodium command ...` without a GUI, TUI or TTY. Output is plain line-oriented text; headless
  control adds no dashboards, spinners or chrome. A control connection is not an attached viewer
  and does not count against the viewers attached to a session. The tmux-like prompt (`leader :`, or a
  configured binding) runs the same command dispatcher (`rename-session`, `rename-tab`, layout,
  tab/pane and Lua plugin commands).
- **BSP-style panes.** One new-pane action splits the focused pane: the new pane opens to its right
  when the focused pane is at least as wide as tall, otherwise below it. No manual split-direction
  command; tiled panes resize and swap through `resize-pane`/`swap-pane` (`specs/pane-resize-swap`),
  and pane ids are stable, never reused.
- **libghostty only.** `sodium` uses libghostty, built from the pinned vendored source with the
  pinned Zig toolchain, as its only terminal engine. No runtime library loader, no hand-written ABI,
  no fallback or alternative terminal emulator.
- **Kitty-like native window.** The native client is a plain OS window with only the platform's
  standard title bar; `chrome.enabled = false` hides the title bar, border and controls. No custom
  header bars, toolbars, sidebars or client-drawn window chrome. TUI has no upload capability.
- **v0.1 scope.** First ship the daemon, pinned libghostty, tabs with BSP panes, TUI (including
  Kitty rendering clipped per pane), headless CLI and a minimal Windows native client (Win32 title
  bar, Kitty compositing, drop/paste uploads). The Linux GTK4 native client uses the same
  plain-window rule; macOS AppKit remains a later milestone.
- **Uploads and keymap stay small.** Uploads accept any regular file (documents, images, plaintext)
  up to `upload.max_mb` (default 20, configurable 1…4096), created exclusively and never injected on
  failure. Keybinding modifiers are `ctrl`/`alt`/`shift` only; direct chords use letters, digits,
  named keys or function keys (no `super`/punctuation), while a leader second key may be a single
  plain punctuation token such as `:` for `leader :`.
- **Resume is normal while the session host lives.** If the session host still holds the session's
  processes, reattaching resumes it normally: the same tabs, live panes, scrollback and terminal
  contents are there. Detaching never kills them. Restarting or updating the public `sodiumd`
  frontend or client windows preserves the live session host and its sessions.
- **No resurrect once the processes are gone.** After the session host exits or the machine
  reboots, the processes are gone. Never restore exited processes, tabs, layouts or scrollback
  from disk; attaching to that session name starts a fresh session.
- **No clutter.** No sidebars, persistent session lists, badges, dashboards or custom window
  chrome. The only chrome is the existing single cell-rendered status/tab row: tabs, optional tab
  titles, and opt-in configured `status.left`/`status.right` `#{token}` widgets (user, host, git
  branch/status, cwd, Lua widgets). Unfocused panes dim toward the background (`colors.unfocused_dim`)
  via the cell DIM attribute. Lua (`init.lua` + `plugins/*.lua`) is opt-in local config/plugins for
  `sodium.set`, `sodium.command` and `sodium.widget`.

## Code Generation Rules — Ponytail

Take the `ponytail` skill's ladder before writing code; read every place the change must reach
(callers, tests, fixtures, config, exports). **The smallest complete change wins:**

1. Does it need to exist? Skip features, options and flexibility nobody asked for; name them in one line.
2. Already in this codebase (a helper, component, service, pattern)? Use it the way the code around it does.
3. Standard library or platform feature? Use it; a house component beats a native widget.
4. An installed dependency? Use it. Never add a dependency for a few lines.
5. Can it be one line a reader gets at a glance? One line.
6. Otherwise: the minimum code that works.

- Lazy about the solution, never about the change: finish callers, tests and fixtures your change breaks.
- No abstraction, wrapper, option, config or "for later" code nobody asked for; deletion beats
  addition; keep the structure the codebase already has; shortest working diff once complete.
- Split by responsibility, not line count: each file and function keeps one clear reason to
  change; extract a module only when it owns a distinct concern with a clean seam, never to
  shorten another file or add pass-through helpers.
- Bug fix: grep every caller, then fix the root cause once in the shared code.
- Comment only the why the code cannot show, in one line; a known shortcut gets
  `shortcut: <the limit>, <when to upgrade>`.
- Between equal-size options, take the one correct on edge cases.
- Lazy code without its check is unfinished: new non-trivial logic (branch, loop, parser, money,
  security, new script/app) leaves one small test or assert-based self-check. Trivial changes need none.
- Never cut: trust-boundary validation, error handling that prevents data loss, security,
  accessibility, hardware calibration, anything the user asked for.
- End a coding reply with one or two lines: what you skipped or did not check, and any risk.
- Review with `ponytail-review`, audit the whole repo with `ponytail-audit`, list deferred shortcuts
  with `ponytail-debt`.

**NO FUTURE/TODO CODE**

- Only generate code that is immediately used and requested.
- No placeholder functions, structs or modules for "future use"; no `TODO` comments; no feature
  that was not requested.

**NO UNUSED CODE SUPPRESSION**

- Never suppress dead-code or unused warnings (`#[allow(dead_code)]`, `// eslint-disable`, `# noqa`
  for unused symbols); never prefix variables with `_` to silence them.
- If code is unused, remove it instead of suppressing the warning.

## Behavioral Guidelines

- **Think, then keep it small.** State assumptions, present competing interpretations instead of
  choosing silently, and push back when a simpler approach exists; no abstraction for single-use
  code, no unrequested configurability.
- **A spec is pre-approval.** Asking happens while the spec is written, never after. Once
  `specs/<slug>/` exists and `spec-check.py` prints `ok`, everything in it is settled: read it,
  decide from it, record the decision, execute — unattended if that is the run.
- **Surgical changes.** Do not improve adjacent code or refactor what is not broken; match the
  existing style and remove only the orphans your change created.
- **Goal-driven.** Turn the task into something verifiable and loop until it passes; state a plan
  with a check per step. No new documentation files; comments only where needed.

## Verification

- The gate is `bash scripts/check_gate.sh`; a change may not add to its failures. Run it after the
  last edit; a change that keeps behaviour needs only the project's static check, a behaviour change
  needs the tests of the changed code and its callers, and every edge case the request names must
  be run — reasoning is not evidence.
- Every check runs in seconds on the code in question alone: its tests and its callers', a
  micro-benchmark, a scaled-down input — never the whole suite when a narrower check answers.
- Report only verification actually run; label unobserved claims as inference.

## Code Review Checklist

- [ ] No TODO or placeholder code; no dead-code suppression, no underscore variables; everything used.
- [ ] Product stance respected: simple but capable, never described as agentic, no dead-session
      resurrection.
- [ ] Assumptions stated, tradeoffs surfaced, success criteria verified, changes surgical.
- [ ] Memory consulted (`bun run memread`) and updated if durable; matching skill read; every skill
      or docs page made stale updated; touched `SKILL.md` ≤ 4,500 chars (`wc -m`).
- [ ] Ponytail pass: every line needed, no unrequested abstraction or dependency, shortcuts marked
      `shortcut: <limit>, <when to upgrade>`, new non-trivial logic has one small test.
- [ ] Version bumped in all six crate `Cargo.toml` files per **Versioning** (minor for new
      features, patch for fixes/refactors/compatibility additions; never major).
- [ ] `bash scripts/check_gate.sh` green after the last edit.
- [ ] Both `bun run live` (no unclaimed conflict) and `bun run release` done on hand-back.

## Project Rules

- **Stack:** Rust workspace (Cargo 1.99, edition 2024) with the six crates above; binaries
  `sodium` and `sodiumd` live in `crates/sodium-cli`. `sodium-proto` is std-only and only
  `sodium-ghostty-sys` calls libghostty.
- **Dependencies:** the list under Dependencies is exhaustive; std before any new dependency, and
  only on explicit ask. OS-specific crates are cfg-gated with a reason (`nix` on Unix, `windows`
  on Windows, GTK4 on Linux; macOS AppKit later).
- **libghostty:** mandatory and pinned; built from the vendored submodule with the pinned Zig
  (`crates/sodium-ghostty-sys/LIBGHOSTTY_PIN`). No runtime library loader and no alternate
  terminal engine. Set `ZIG=/path/to/zig` when Zig is not on `PATH`.
- **Checks:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, plus
  the loop tests — all run by `bash scripts/check_gate.sh`. Clippy warnings fail the gate, so no
  `#[allow(...)]` to escape them; fix the code.
- **Windows packaging:** `bun run build` (`windows/build.ts`) runs `cargo build --release`, compiles
  `windows/sodium.iss` with Inno Setup 6 into `dist/sodium-<version>-windows-x86_64-setup.exe`, and
  packages `dist/sodium-<version>-windows-x86_64-portable.zip`. Both ship the vendored Windows
  Terminal ConPTY pair (`windows/conpty/conpty.dll` + `OpenConsole.exe`), staged beside the
  session host so Kitty graphics relay through ConPTY (inbox ConPTY strips APC). End users need
  neither Bun nor Inno Setup. Build prerequisites: Bun 1.4, Inno Setup 6
  (`winget install -e --id JRSoftware.InnoSetup`) and the Windows built-in `tar.exe`. No
  PowerShell installer scripts.
- **Loop tooling:** `bun` + `package.json` drive `scripts/memory`, `scripts/live`, and
  `windows/build.ts`; do not add npm dependencies or mix JS into the crates.
- **Versioning:** every crate's `Cargo.toml` carries the same `major.minor.patch` version (currently
  `0.11.0`; regenerate `Cargo.lock` when it changes). Bump in the same change that requires it:
  - **major** — never bumped by agents; only a human changes it.
  - **minor** — every time new features are introduced.
  - **patch** — fixes, bug fixes, refactors and compatibility additions.
  A change that adds a feature bumps minor only (not minor + patch); docs, tests and
  loop-tooling-only changes do not bump. Update the version in the README badge and packaging
  examples and any doc that states it in the same change.
- **Platforms:** developed on Windows with MSYS bash (`C:/...` paths for bun; `/c/...` also works
  in bash). v0.1 ships the Windows native GUI; Linux and macOS native backends are later
  milestones. Keep the workspace compiling on all three OSes — no OS-specific code without a cfg
  guard and a reason.
