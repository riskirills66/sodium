# Pane zoom and floating pane — tasks

> Base: `13a82c5`. Every task leaves `cargo fmt --check`, clippy and its named tests green.

## Lane A — core, protocol, CLI

> Files: `crates/sodium-core/src/layout.rs`, `crates/sodium-core/src/tabs.rs`, `crates/sodium-core/src/compositor.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/graphics.rs`, `crates/sodium-core/src/command.rs`, `crates/sodium-core/src/control.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-core/src/keymap.rs`, `crates/sodium-proto/src/lib.rs`, `crates/sodium-cli/src/args.rs`

### T1.1 — Layout geometry and tab state for zoom/floating
- Requirement: R1, R2, R3, R4
- Files: `crates/sodium-core/src/layout.rs`, `crates/sodium-core/src/tabs.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core layout` → new geometry/tab tests pass, existing layout tests pass
- Notes: add `floating_rects`, `tab_geometry`, per-tab `zoomed`/`floating`, zoom-clear rules, floating create/close/promote; keep `Layout` tiled leaves untouched.

### T1.2 — Session zoom/floating lifecycle and graphics occlusion
- Requirement: R1, R2, R3, R4, R7
- Files: `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/graphics.rs`, `crates/sodium-core/src/compositor.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core layout_` → zoom/floating resize, compose border, and occlusion tests pass
- Notes: size visible panes via `Tab::geometry`; focus/mouse use same geometry; compositor draws tiles, dividers, floating overlay+border, tab row; filter tiled placements whose origin falls inside the floating outer rect.

### T1.3 — Wire commands, keymap, prompt and control
- Requirement: R5, R6
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/keymap.rs`, `crates/sodium-core/src/command.rs`, `crates/sodium-core/src/control.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-cli/src/args.rs`
- Depends on: T1.2
- Verify: `cargo test -p sodium-proto && cargo test -p sodium-core keymap && cargo test -p sodium-core command && cargo test -p sodium-cli` → protocol roundtrips/tags, keymap defaults, prompt dispatch and CLI pane parsing pass
- Notes: bump `PROTOCOL_VERSION` to 7; append Command tags 13/14 and ControlAction tags 17/18; wire `leader z`/`leader f` defaults, `zoom-pane`/`new-floating-pane` prompt commands, and `pane zoom`/`pane new-floating` CLI subcommands.

## Lane B — documentation and contract updates

> Files: `specs/sodium/requirements.md`, `docs/design-notes.md`, `docs/operations.md`, `README.md`

### T2.1 — Update docs for zoom and floating panes
- Requirement: R1, R2, R3, R4, R5, R6, R7
- Files: `specs/sodium/requirements.md`, `docs/design-notes.md`, `docs/operations.md`, `README.md`
- Depends on: none
- Verify: `python .agents/skills/specs/references/spec-check.py specs/pane-zoom-floating` → `ok`; documentation review finds no stale “no zoom/floating” claim
- Notes: update the old non-goal row and action/command tables, add design decisions for zoom/floating and CLI/prompt docs, mention defaults `leader z`/`leader f` and protocol version 7.

## Execution log

- 2027-01-01 — Implemented pane zoom (full content area, per-tab state, focus/split clears, PTY restore),
  one centered floating pane per tab (lifecycle, promotion, compositor border, Kitty occlusion),
  `pane zoom` / `pane new-floating`, prompt commands, default `leader z` / `leader f` bindings and
  protocol v7 command/control tags.
- Also fixed BSP split orientation with subpixel `CellMetrics` (thousandths of a pixel),
  DPI-aware fractional GUI font metrics sent in `Hello` before the first split and in `Resize`, and
  added layout/session/server regression tests for a 78×30 right pane with 8.6×23 px cells.
- Follow-up fix: added client `ViewportMetrics` (protocol v8) so split orientation uses the pane's
  rendered viewport pixel share, including sub-cell remainder; GUI sends padded grid pixels on
  every `Resize`.
- Verification: `cargo fmt --check`; `cargo clippy --all-targets -- -D warnings`; `cargo test`
  (230 passed, 15 suites); `python .agents/skills/specs/references/spec-check.py
  specs/pane-zoom-floating` → `ok`; `bun test scripts/live` (21 passed). `bun test scripts/memory`
  has a pre-existing date-dependent failure (`delete` fixture hardcodes prefix `2026` while memory
  ids use today's year 2027).
